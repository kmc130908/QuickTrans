use std::cmp::Ordering;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;

use crate::core::{config, downloader, logger};

/// 统一以 Cargo.toml 的 package.version 作为单一版本号来源（P2-11）
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const MANIFEST_URLS: [&str; 2] = [
    "https://cdn.jsdelivr.net/gh/kmc130908/QuickTrans@main/version.json",
    "https://raw.githubusercontent.com/kmc130908/QuickTrans/main/version.json",
];

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub notes: String,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u32,
    minor: u32,
    patch: u32,
    pre: Option<String>,
}

fn parse_semver(v: &str) -> Option<SemVer> {
    let trimmed = v.trim().trim_start_matches(['v', 'V']);
    // 忽略 +build 元数据
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => {
            let p = p.trim();
            (c, if p.is_empty() { None } else { Some(p.to_string()) })
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn cmp_prerelease(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// 遵循 SemVer 2.0.0 规则比较版本（正式版 `3.0.0` 大于预发布版 `3.0.0-gpui`）
pub fn is_newer_version(remote: &str, local: &str) -> bool {
    let (Some(r), Some(l)) = (parse_semver(remote), parse_semver(local)) else {
        return false;
    };
    let core_ord = (r.major, r.minor, r.patch).cmp(&(l.major, l.minor, l.patch));
    if core_ord != Ordering::Equal {
        return core_ord == Ordering::Greater;
    }
    match (r.pre.as_deref(), l.pre.as_deref()) {
        (None, None) => false,
        (None, Some(_)) => true,  // 正式版 > 预发布版
        (Some(_), None) => false, // 预发布版 < 正式版
        (Some(rp), Some(lp)) => cmp_prerelease(rp, lp) == Ordering::Greater,
    }
}

fn get_non_empty_str<'a>(doc: &'a Value, key: &str) -> Option<&'a str> {
    doc.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 严格按 `(urlKey, sha256Key)` 成对选择下载地址与校验哈希，避免 URL 与 SHA256 错配或空串阻塞回退
pub fn select_download_pair(doc: &Value) -> Option<(String, Option<String>)> {
    const PAIRS: [(&str, &str); 4] = [
        ("liteZipUrl", "liteZipSha256"),
        ("liteUrl", "liteSha256"),
        ("zipUrl", "zipSha256"),
        ("url", "sha256"),
    ];
    for (url_key, sha_key) in PAIRS {
        if let Some(link) = get_non_empty_str(doc, url_key) {
            let sha = get_non_empty_str(doc, sha_key).map(String::from);
            return Some((link.to_string(), sha));
        }
    }
    None
}

/// 检查远端 `version.json`：优先 jsDelivr CDN，若返回陈旧版本（<= 本地）继续回退直连 GitHub Raw 复核
pub async fn check_for_update() -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;

    let mut any_ok = false;
    for url in MANIFEST_URLS {
        let Ok(resp) = client.get(url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(doc) = resp.json::<Value>().await else {
            continue;
        };
        let Some(ver) = get_non_empty_str(&doc, "version") else {
            continue;
        };
        let Some((link, sha256)) = select_download_pair(&doc) else {
            continue;
        };
        any_ok = true;
        let notes = get_non_empty_str(&doc, "notes")
            .or_else(|| get_non_empty_str(&doc, "releaseNotes"))
            .unwrap_or("")
            .to_string();

        if is_newer_version(ver, CURRENT_VERSION) {
            return Ok(Some(UpdateInfo {
                version: ver.to_string(),
                url: link,
                notes,
                sha256,
            }));
        }
        // jsDelivr CDN 可能存在缓存延迟：若当前源未发现更新，继续检查下一个兜底源
    }

    if any_ok {
        Ok(None)
    } else {
        Err("检查更新失败，请检查网络连接".into())
    }
}

fn is_zip_url(url: &str) -> bool {
    let path_part = url.split('?').next().unwrap_or(url);
    path_part.to_ascii_lowercase().ends_with(".zip")
}

fn starts_with_bytes(path: &Path, b0: u8, b1: u8) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 2];
    f.read_exact(&mut head).is_ok() && head[0] == b0 && head[1] == b1
}

/// 校验文件是有效的 Windows PE 可执行文件（体积 >= 256 KB 且头部为 `MZ`）
pub fn is_valid_exe_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.len() >= 256 * 1024 && starts_with_bytes(path, b'M', b'Z')
}

/// 是否已有下载好、待替换重启的新版本 `QuickTrans.exe.new`
pub fn has_pending_update(base_dir: &Path) -> bool {
    is_valid_exe_file(&base_dir.join("QuickTrans.exe.new"))
}

/// 启动时清理上次更新残留的 `<exe>.old`
pub fn cleanup_old_exe() {
    if let Ok(exe) = std::env::current_exe() {
        let mut old = exe.as_os_str().to_os_string();
        old.push(".old");
        let old_path = PathBuf::from(old);
        if old_path.is_file() {
            let _ = fs::remove_file(&old_path);
        }
    }
}

/// 从更新压缩包中提取主程序 `.exe` 并校验 PE `MZ` 魔数后落盘到 `target_exe_path`
pub fn extract_exe_from_zip(zip_path: &Path, target_exe_path: &Path) -> Result<(), String> {
    let mut extracting_os = target_exe_path.as_os_str().to_os_string();
    extracting_os.push(".extracting");
    let extracting = PathBuf::from(extracting_os);

    let res = (|| -> Result<(), String> {
        let file = File::open(zip_path).map_err(|e| format!("打开更新压缩包失败：{e}"))?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|e| format!("更新压缩包格式无效：{e}"))?;

        let mut chosen_idx: Option<usize> = None;
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| format!("读取更新压缩包条目失败：{e}"))?;
            if entry.is_dir() {
                continue;
            }
            let raw_name = entry.name().replace('\\', "/");
            let rel = Path::new(&raw_name);
            if rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            }) {
                return Err(format!("更新压缩包包含非法路径：{raw_name}"));
            }
            let fname = rel
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if chosen_idx.is_none()
                && (fname == "quicktrans.exe" || fname == "quicktrans-gpui.exe")
            {
                chosen_idx = Some(i);
            }
        }

        let Some(idx) = chosen_idx else {
            return Err("更新压缩包里找不到主程序（QuickTrans.exe）".into());
        };
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("读取更新程序条目失败：{e}"))?;
        let mut dst = File::create(&extracting).map_err(|e| format!("创建临时解压文件失败：{e}"))?;
        io::copy(&mut entry, &mut dst).map_err(|e| format!("解压更新程序失败：{e}"))?;
        dst.flush().map_err(|e| format!("刷新解压文件失败：{e}"))?;
        drop(dst);

        if !is_valid_exe_file(&extracting) {
            return Err("解压出的更新程序无效（非有效 PE 或体积过小）".into());
        }
        config::atomic_replace(&extracting, target_exe_path)
            .map_err(|e| format!("保存新版本文件失败：{e}"))?;
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&extracting);
    }
    res
}

/// 下载新版本到 `base_dir\QuickTrans.exe.new`（支持断点续传、SHA256 校验、ZIP 解包与 PE `MZ` 校验）
pub async fn download_update<F>(
    info: &UpdateInfo,
    base_dir: &Path,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(u64, u64) + Send + Sync + 'static,
{
    let target = base_dir.join("QuickTrans.exe.new");
    let expect_zip = is_zip_url(&info.url);
    let temp = if expect_zip {
        base_dir.join("QuickTrans.exe.zip.part")
    } else {
        base_dir.join("QuickTrans.exe.new.part")
    };

    let client = reqwest::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("初始化下载客户端失败：{e}"))?;

    download_file_with_resume(&client, &info.url, &temp, &on_progress).await?;

    if let Some(ref expected_sha) = info.sha256 {
        let p = temp.clone();
        let exp = expected_sha.clone();
        let sha_res = tokio::task::spawn_blocking(move || downloader::verify_sha256(&p, &exp))
            .await
            .map_err(|e| format!("校验线程异常：{e}"))?;
        if let Err(e) = sha_res {
            let del = temp.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(&del);
            })
            .await;
            return Err(format!("更新包校验失败，已删除损坏文件，请重试：{e}"));
        }
    }

    let temp_check = temp.clone();
    let is_pk = tokio::task::spawn_blocking(move || starts_with_bytes(&temp_check, b'P', b'K'))
        .await
        .unwrap_or(false);

    if expect_zip || is_pk {
        let t_zip = temp.clone();
        let t_dst = target.clone();
        tokio::task::spawn_blocking(move || extract_exe_from_zip(&t_zip, &t_dst))
            .await
            .map_err(|e| format!("解压更新包线程异常：{e}"))??;
        let del = temp;
        let _ = tokio::task::spawn_blocking(move || {
            let _ = fs::remove_file(&del);
        })
        .await;
    } else {
        let t_exe = temp.clone();
        let valid = tokio::task::spawn_blocking(move || is_valid_exe_file(&t_exe))
            .await
            .unwrap_or(false);
        if !valid {
            let del = temp;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(&del);
            })
            .await;
            return Err("下载的文件不是有效的 Windows 可执行程序，已删除".into());
        }
        let t_src = temp;
        let t_dst = target.clone();
        tokio::task::spawn_blocking(move || config::atomic_replace(&t_src, &t_dst))
            .await
            .map_err(|e| format!("保存新版本线程异常：{e}"))?
            .map_err(|e| format!("保存新版本失败：{e}"))?;
    }

    logger::log(format!("Update v{} downloaded to {}", info.version, target.display()));
    Ok(target)
}

async fn download_file_with_resume<F>(
    client: &reqwest::Client,
    url: &str,
    temp_path: &Path,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(u64, u64) + Send + Sync,
{
    for attempt in 0..2 {
        let meta_path = temp_path.to_path_buf();
        let mut existing = tokio::task::spawn_blocking(move || {
            fs::metadata(&meta_path).map(|m| m.len()).unwrap_or(0)
        })
        .await
        .unwrap_or(0);

        let mut req = client.get(url);
        if existing > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
        }
        let resp = req.send().await.map_err(|e| format!("下载连接失败：{e}"))?;
        let status = resp.status();

        if existing > 0 && status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            let del = temp_path.to_path_buf();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(&del);
            })
            .await;
            if attempt == 0 {
                continue;
            }
            return Err("下载断点越界（HTTP 416）".into());
        }

        let append = if existing > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
            true
        } else {
            if !status.is_success() {
                return Err(format!("更新服务器返回 HTTP {}", status.as_u16()));
            }
            existing = 0;
            false
        };

        let content_len = resp.content_length().unwrap_or(0);
        let total = if content_len > 0 {
            existing + content_len
        } else {
            0
        };

        let (wr_tx, mut wr_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
        let wp = temp_path.to_path_buf();
        let writer = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut file = if append {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&wp)
                    .map_err(|e| format!("打开更新缓存失败：{e}"))?
            } else {
                File::create(&wp).map_err(|e| format!("创建更新缓存失败：{e}"))?
            };
            while let Some(chunk) = wr_rx.blocking_recv() {
                file.write_all(&chunk)
                    .map_err(|e| format!("写入更新缓存失败：{e}"))?;
            }
            file.flush().map_err(|e| format!("刷新更新缓存失败：{e}"))?;
            Ok(())
        });

        let mut stream = resp.bytes_stream();
        let mut received = existing;
        let mut last_report = Instant::now();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| format!("下载更新流中断：{e}"))?;
            let len = bytes.len() as u64;
            wr_tx
                .send(bytes.to_vec())
                .await
                .map_err(|_| "更新写盘通道关闭".to_string())?;
            received += len;
            if last_report.elapsed() >= Duration::from_millis(100) {
                last_report = Instant::now();
                on_progress(received, total);
            }
        }
        drop(wr_tx);
        writer
            .await
            .map_err(|e| format!("更新写盘线程异常：{e}"))??;
        on_progress(received, total);

        if total > 0 && received < total {
            return Err(format!("更新下载未完成（{received}/{total} 字节），请重试续传"));
        }
        return Ok(());
    }
    Err("下载更新失败".into())
}

fn escape_batch_percent(path: &Path) -> String {
    path.to_string_lossy().replace('%', "%%")
}

fn build_apply_update_batch_script(
    exe: &Path,
    old_exe: &Path,
    new_exe: &Path,
    launch_after: bool,
) -> String {
    let exe_esc = escape_batch_percent(exe);
    let old_esc = escape_batch_percent(old_exe);
    let new_esc = escape_batch_percent(new_exe);
    let launch_line = if launch_after {
        format!("start \"\" \"{exe_esc}\"\r\n")
    } else {
        String::new()
    };
    let rollback_launch_line = if launch_after {
        format!("    if exist \"{exe_esc}\" start \"\" \"{exe_esc}\"\r\n")
    } else {
        String::new()
    };

    format!(
        "@echo off\r\n\
setlocal DisableDelayedExpansion\r\n\
chcp 65001 >nul\r\n\
for /L %%i in (1,1,5) do (\r\n\
    ping -n 2 127.0.0.1 >nul\r\n\
    if exist \"{exe_esc}\" move /y \"{exe_esc}\" \"{old_esc}\" >nul 2>nul\r\n\
    if not exist \"{exe_esc}\" goto :apply\r\n\
)\r\n\
if exist \"{exe_esc}\" goto :cleanup\r\n\
:apply\r\n\
move /y \"{new_esc}\" \"{exe_esc}\" >nul 2>nul\r\n\
if errorlevel 1 (\r\n\
    if exist \"{old_esc}\" move /y \"{old_esc}\" \"{exe_esc}\" >nul 2>nul\r\n\
{rollback_launch_line}\
    goto :cleanup\r\n\
)\r\n\
{launch_line}\
del /f /q \"{old_esc}\" >nul 2>nul\r\n\
:cleanup\r\n\
(goto) 2>nul & del /f /q \"%~f0\" >nul 2>nul & exit /b 0\r\n"
    )
}

/// 启动隐藏批处理脚本：轮询等待本进程释放句柄（最长 ~5 秒）→ 当前 exe 改名 `.old`
/// → `.new` 覆盖原路径（若失败则自动将 `.old` 回滚回原路径）→ 重启并清理 `.old`
pub fn apply_and_restart(base_dir: &Path) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let new_exe = base_dir.join("QuickTrans.exe.new");
    if !is_valid_exe_file(&new_exe) {
        return false;
    }

    let mut old_os = exe.as_os_str().to_os_string();
    old_os.push(".old");
    let old_exe = PathBuf::from(old_os);

    let script = build_apply_update_batch_script(&exe, &old_exe, &new_exe, true);
    let script_path = std::env::temp_dir().join(format!(
        "qt_apply_update_{}_{}.cmd",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(e) = fs::write(&script_path, script.as_bytes()) {
        logger::log(format!("Failed to write update batch script: {e}"));
        return false;
    }

    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match std::process::Command::new("cmd.exe")
        .env("QT_UPD_SCRIPT", &script_path)
        .raw_arg("/v:on /d /c \"\"!QT_UPD_SCRIPT!\"\"")
        .current_dir(base_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(_) => {
            logger::log("Update apply-and-restart batch script spawned");
            true
        }
        Err(e) => {
            let _ = fs::remove_file(&script_path);
            logger::log(format!("Failed to spawn update script: {e}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zip::write::SimpleFileOptions;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("3.1.0", "3.0.0-gpui"));
        assert!(!is_newer_version("2.6.2", "3.0.0-gpui"));
        // 正式版 3.0.0 应大于预发布版 3.0.0-gpui（SemVer 2.0.0）
        assert!(is_newer_version("3.0.0", "3.0.0-gpui"));
        assert!(!is_newer_version("3.0.0-gpui", "3.0.0"));
        assert!(is_newer_version("3.0.0-rc.1", "3.0.0-beta.2"));
        assert!(is_newer_version("v3.0.1", "3.0.0"));
        assert!(!is_newer_version("3.0.0-gpui", "3.0.0-gpui"));
        assert_eq!(CURRENT_VERSION, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn select_download_pair_pairs_url_and_sha256_strictly() {
        // liteZipUrl 为空串时应回退到 zipUrl，且不得拿走 liteZipSha256
        let doc = json!({
            "liteZipUrl": "   ",
            "liteZipSha256": "WRONG_SHA",
            "zipUrl": "https://example.com/app.zip",
            "zipSha256": "ZIP_SHA",
            "url": "https://example.com/app.exe",
            "sha256": "EXE_SHA"
        });
        assert_eq!(
            select_download_pair(&doc),
            Some((
                "https://example.com/app.zip".into(),
                Some("ZIP_SHA".into())
            ))
        );

        // zipUrl 存在但无 zipSha256 时，不得借用 url 的 sha256
        let doc2 = json!({
            "zipUrl": "https://example.com/app.zip",
            "url": "https://example.com/app.exe",
            "sha256": "EXE_SHA"
        });
        assert_eq!(
            select_download_pair(&doc2),
            Some(("https://example.com/app.zip".into(), None))
        );
    }

    #[test]
    fn extract_exe_from_zip_validates_mz_and_size() {
        let dir = std::env::temp_dir().join(format!("qt_upd_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // 1. 合法 MZ + >= 256KB
        let ok_zip = dir.join("ok.zip");
        {
            let f = File::create(&ok_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("QuickTrans.exe", SimpleFileOptions::default())
                .unwrap();
            let mut payload = vec![0u8; 300 * 1024];
            payload[0] = b'M';
            payload[1] = b'Z';
            zw.write_all(&payload).unwrap();
            zw.finish().unwrap();
        }
        let target = dir.join("QuickTrans.exe.new");
        extract_exe_from_zip(&ok_zip, &target).unwrap();
        assert!(is_valid_exe_file(&target));

        // 2. 非法魔数应被拒绝
        let bad_zip = dir.join("bad.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("QuickTrans.exe", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&vec![0x41u8; 300 * 1024]).unwrap();
            zw.finish().unwrap();
        }
        let target_bad = dir.join("Bad.exe.new");
        assert!(extract_exe_from_zip(&bad_zip, &target_bad).is_err());
        assert!(!target_bad.exists());

        // 3. 压缩包内仅有其他名称 .exe（即使合法 MZ >= 256KB）也必须拒绝，禁止回退取第一个 .exe
        let wrong_name_zip = dir.join("wrong_name.zip");
        {
            let f = File::create(&wrong_name_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("helper-tool.exe", SimpleFileOptions::default())
                .unwrap();
            let mut payload = vec![0u8; 300 * 1024];
            payload[0] = b'M';
            payload[1] = b'Z';
            zw.write_all(&payload).unwrap();
            zw.finish().unwrap();
        }
        let target_wrong = dir.join("Wrong.exe.new");
        assert!(extract_exe_from_zip(&wrong_name_zip, &target_wrong).is_err());
        assert!(!target_wrong.exists());

        // 4. quicktrans-gpui.exe 精确匹配应放行
        let gpui_zip = dir.join("gpui_name.zip");
        {
            let f = File::create(&gpui_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("sub/quicktrans-gpui.exe", SimpleFileOptions::default())
                .unwrap();
            let mut payload = vec![0u8; 300 * 1024];
            payload[0] = b'M';
            payload[1] = b'Z';
            zw.write_all(&payload).unwrap();
            zw.finish().unwrap();
        }
        let target_gpui = dir.join("Gpui.exe.new");
        extract_exe_from_zip(&gpui_zip, &target_gpui).unwrap();
        assert!(is_valid_exe_file(&target_gpui));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_batch_script_escapes_percent_and_rolls_back_on_move_failure() {
        assert_eq!(
            escape_batch_percent(Path::new(r"D:\100%Dir\%OS%\QuickTrans.exe")),
            r"D:\100%%Dir\%%OS%%\QuickTrans.exe"
        );

        // 在带 `%` 字符的真实目录中验证：当 .new 不存在导致覆盖失败时，.old 自动回滚回 QuickTrans.exe
        let dir = std::env::temp_dir().join(format!("qt_upd_100%OS%_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("QuickTrans.exe");
        let old_exe = dir.join("QuickTrans.exe.old");
        let missing_new = dir.join("QuickTrans.exe.new");
        fs::write(&exe, b"original-v3.1.0-binary").unwrap();

        let script = build_apply_update_batch_script(&exe, &old_exe, &missing_new, false);
        let script_path = dir.join("rollback_test.cmd");
        fs::write(&script_path, script.as_bytes()).unwrap();

        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("cmd.exe")
            .env("QT_UPD_SCRIPT", &script_path)
            .raw_arg("/v:on /d /c \"\"!QT_UPD_SCRIPT!\"\"")
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!script_path.exists());
        assert!(exe.is_file(), "QuickTrans.exe must be restored on failure");
        assert_eq!(fs::read(&exe).unwrap(), b"original-v3.1.0-binary");
        assert!(!old_exe.exists(), ".old should have been moved back");

        // 再测正常替换成功路径（同样在带 `%OS%` 的目录内）
        let valid_new = dir.join("QuickTrans.exe.new");
        fs::write(&valid_new, b"upgraded-v3.1.1-binary").unwrap();
        let ok_script = build_apply_update_batch_script(&exe, &old_exe, &valid_new, false);
        let ok_script_path = dir.join("upgrade_ok_test.cmd");
        fs::write(&ok_script_path, ok_script.as_bytes()).unwrap();
        let ok_status = std::process::Command::new("cmd.exe")
            .env("QT_UPD_SCRIPT", &ok_script_path)
            .raw_arg("/v:on /d /c \"\"!QT_UPD_SCRIPT!\"\"")
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(ok_status.success());
        assert!(!ok_script_path.exists());
        assert_eq!(fs::read(&exe).unwrap(), b"upgraded-v3.1.1-binary");
        assert!(!old_exe.exists());
        assert!(!valid_new.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
