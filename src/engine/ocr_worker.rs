use std::collections::HashSet;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncBufReader};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::core::config::AppConfig;
use crate::core::logger;

pub const PIPE_NAME_PREFIX: &str = "QuickTrans_OcrWorker_";
const ORT_DLL_NAME: &str = "onnxruntime.dll";

/// 当前父进程专属会话命名管道名（带父进程 PID + 128-bit 随机后缀，防同机命名抢占与跨进程伪造调用）
pub fn session_pipe_name() -> &'static str {
    static SESSION_PIPE: OnceLock<String> = OnceLock::new();
    SESSION_PIPE.get_or_init(|| {
        let pid = std::process::id();
        let nonce = &Uuid::new_v4().simple().to_string()[..16];
        format!("{PIPE_NAME_PREFIX}{pid}_{nonce}")
    })
}

/// 离线 OCR 专用临时截图白名单目录（`%TEMP%\QuickTrans\`）
pub fn ocr_temp_dir() -> PathBuf {
    std::env::temp_dir().join("QuickTrans")
}
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ERROR_PIPE_BUSY: i32 = 231;
const PIPE_PING_CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const PIPE_PING_IO_TIMEOUT: Duration = Duration::from_secs(2);
const PIPE_OCR_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const PIPE_OCR_IO_TIMEOUT: Duration = Duration::from_secs(30);
const RUN_ONCE_TIMEOUT: Duration = Duration::from_secs(30);

static PIPE_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

fn pipe_lock() -> &'static AsyncMutex<()> {
    PIPE_LOCK.get_or_init(|| AsyncMutex::new(()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrModelSetInfo {
    pub display_name: String,
    pub dir_path: PathBuf,
    pub det_path: PathBuf,
    pub rec_path: PathBuf,
    pub cls_path: Option<PathBuf>,
    pub total_bytes: u64,
    pub is_external: bool,
}

impl OcrModelSetInfo {
    pub fn size_text(&self) -> String {
        if self.total_bytes >= 1024 * 1024 * 1024 {
            format!("{:.2} GB", self.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0))
        } else if self.total_bytes >= 1024 * 1024 {
            format!("{:.1} MB", self.total_bytes as f64 / (1024.0 * 1024.0))
        } else {
            format!("{:.0} KB", self.total_bytes as f64 / 1024.0)
        }
    }

    pub fn has_cls(&self) -> bool {
        self.cls_path.as_ref().is_some_and(|p| p.is_file())
    }
}

pub fn onnxruntime_dll_path(base_dir: &Path) -> PathBuf {
    base_dir.join("ocr-engine").join(ORT_DLL_NAME)
}

pub fn ocr_models_root(base_dir: &Path) -> PathBuf {
    base_dir.join("ocr-models")
}

pub fn is_worker_installed(base_dir: &Path) -> bool {
    onnxruntime_dll_path(base_dir).is_file()
}

pub fn sort_ocr_models(models: &mut [OcrModelSetInfo], order: &str) {
    match order.to_ascii_lowercase().as_str() {
        "size_asc" | "sizeasc" => models.sort_by_key(|a| a.total_bytes),
        "name_asc" | "nameasc" | "name" => models.sort_by(|a, b| {
            a.display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase())
        }),
        "name_desc" | "namedesc" => models.sort_by(|a, b| {
            b.display_name
                .to_ascii_lowercase()
                .cmp(&a.display_name.to_ascii_lowercase())
        }),
        _ => models.sort_by_key(|a| std::cmp::Reverse(a.total_bytes)),
    }
}

pub fn effective_idle_seconds(cfg: &AppConfig) -> i32 {
    if cfg.prewarm_model {
        -1
    } else {
        cfg.ocr_idle_unload_seconds
    }
}

pub fn inspect_ocr_model_dir(dir: &Path, is_external: bool) -> Option<OcrModelSetInfo> {
    if !dir.is_dir() {
        return None;
    }
    let rd = fs::read_dir(dir).ok()?;
    let mut det: Option<PathBuf> = None;
    let mut rec: Option<PathBuf> = None;
    let mut cls: Option<PathBuf> = None;
    let mut total_bytes = 0u64;

    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if name.ends_with(".onnx") {
            total_bytes += len;
            if name.contains("det") {
                det = Some(p);
            } else if name.contains("rec") {
                rec = Some(p);
            } else if name.contains("cls") {
                cls = Some(p);
            }
        } else if name.ends_with(".txt") || name.ends_with(".yml") || name.ends_with(".yaml") {
            total_bytes += len;
        }
    }

    let (det_path, rec_path) = (det?, rec?);
    let display_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ocr-models".into());

    Some(OcrModelSetInfo {
        display_name,
        dir_path: dir.to_path_buf(),
        det_path,
        rec_path,
        cls_path: cls,
        total_bytes,
        is_external,
    })
}

pub fn scan_ocr_models(
    base_dir: &Path,
    custom_dirs: &[String],
    hidden_names: &[String],
) -> Vec<OcrModelSetInfo> {
    let hidden: HashSet<String> = hidden_names
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut result = Vec::new();

    let mut try_add = |dir: PathBuf, is_external: bool| {
        if !dir.is_dir() {
            return;
        }
        let key = dir.to_string_lossy().to_ascii_lowercase();
        if !seen.insert(key) {
            return;
        }
        if let Some(info) = inspect_ocr_model_dir(&dir, is_external) {
            if !is_external && hidden.contains(&info.display_name.to_ascii_lowercase()) {
                return;
            }
            result.push(info);
        }
    };

    let root = ocr_models_root(base_dir);
    if root.is_dir() {
        try_add(root.clone(), false);
        if let Ok(rd) = fs::read_dir(&root) {
            for entry in rd.filter_map(|e| e.ok()) {
                if entry.path().is_dir() {
                    try_add(entry.path(), false);
                }
            }
        }
    }
    for raw in custom_dirs {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let dir = PathBuf::from(t);
        try_add(dir.clone(), true);
        if dir.is_dir()
            && let Ok(rd) = fs::read_dir(&dir)
        {
            for entry in rd.filter_map(|e| e.ok()) {
                if entry.path().is_dir() {
                    try_add(entry.path(), true);
                }
            }
        }
    }
    result.sort_by_key(|a| std::cmp::Reverse(a.total_bytes));
    result
}

pub fn resolve_selected_ocr_model(base_dir: &Path, cfg: &AppConfig) -> Option<OcrModelSetInfo> {
    let list = scan_ocr_models(base_dir, &cfg.custom_ocr_model_dirs, &cfg.hidden_ocr_models);
    if list.is_empty() {
        return None;
    }
    if !cfg.selected_ocr_model.trim().is_empty() {
        let sel = cfg.selected_ocr_model.trim();
        if let Some(m) = list.iter().find(|m| {
            m.display_name.eq_ignore_ascii_case(sel)
                || m.dir_path.to_string_lossy().eq_ignore_ascii_case(sel)
        }) {
            return Some(m.clone());
        }
    }
    list.into_iter().next()
}

pub fn is_ready(base_dir: &Path, cfg: &AppConfig) -> bool {
    is_worker_installed(base_dir) && resolve_selected_ocr_model(base_dir, cfg).is_some()
}

/// 识别 PNG 图片字节流（通过自拉起 `--ocr-worker` 纯 Rust 子进程执行 ONNX 推理，零 .NET 依赖）
pub async fn recognize_png_bytes(
    png_bytes: &[u8],
    base_dir: &Path,
    cfg: &AppConfig,
) -> Result<String, String> {
    let ort_dll = onnxruntime_dll_path(base_dir);
    if !ort_dll.is_file() {
        return Err("未找到离线 OCR 运行时（ocr-engine/onnxruntime.dll），请重新安装或补全组件".into());
    }
    let worker_exe = std::env::current_exe()
        .map_err(|e| format!("无法获取当前程序路径以启动 OCR 子进程：{e}"))?;
    let model = resolve_selected_ocr_model(base_dir, cfg)
        .ok_or_else(|| "未找到离线 OCR 模型，请先在下载中心安装 PP-OCR 模型".to_string())?;

    let temp_dir = ocr_temp_dir();
    let temp_img = temp_dir.join(format!("qt_ocr_{}.png", Uuid::new_v4().simple()));
    let write_dir = temp_dir;
    let write_path = temp_img.clone();
    let bytes_owned = png_bytes.to_vec();
    tokio::task::spawn_blocking(move || {
        fs::create_dir_all(&write_dir)?;
        fs::write(&write_path, &bytes_owned)
    })
    .await
    .map_err(|e| format!("写入临时图片任务异常：{e}"))?
    .map_err(|e| format!("写入临时图片失败：{e}"))?;

    let eff_idle = effective_idle_seconds(cfg);
    let res = if eff_idle == 0 {
        run_once(&worker_exe, &ort_dll, &model.dir_path, cfg.ocr_use_cls, &temp_img).await
    } else {
        let pipe_idle = if eff_idle < 0 { 0 } else { eff_idle };
        run_via_pipe(
            &worker_exe,
            &ort_dll,
            &model.dir_path,
            cfg.ocr_use_cls,
            pipe_idle,
            &temp_img,
        )
        .await
    };

    let del_path = temp_img;
    let _ = tokio::task::spawn_blocking(move || {
        let _ = fs::remove_file(&del_path);
    })
    .await;
    res
}

async fn run_once(
    worker_exe: &Path,
    ort_dll: &Path,
    model_dir: &Path,
    use_cls: bool,
    img_path: &Path,
) -> Result<String, String> {
    let use_cls_arg = if use_cls { "1" } else { "0" };
    let mut cmd = tokio::process::Command::new(worker_exe);
    cmd.current_dir(ort_dll.parent().unwrap_or_else(|| Path::new(".")))
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args([
            "--ocr-worker",
            "--run-once",
            &format!("--ort-dll={}", ort_dll.display()),
            &format!("--model-dir={}", model_dir.display()),
            &format!("--use-cls={use_cls_arg}"),
            &format!("--image={}", img_path.display()),
        ]);

    let child = cmd
        .spawn()
        .map_err(|e| format!("无法启动离线 OCR 子进程：{e}"))?;

    let out = match tokio::time::timeout(RUN_ONCE_TIMEOUT, child.wait_with_output()).await {
        Ok(res) => res.map_err(|e| format!("等待离线 OCR 子进程失败：{e}"))?,
        Err(_) => {
            logger::log("Rust --ocr-worker --run-once timed out after 30s");
            return Err("离线 OCR 识别超时（30 秒）".into());
        }
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last_line = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| {
            if stderr.trim().is_empty() {
                "离线 OCR 未返回结果".to_string()
            } else {
                stderr.trim().to_string()
            }
        })?;
    parse_worker_reply(last_line)
}

async fn run_via_pipe(
    worker_exe: &Path,
    ort_dll: &Path,
    model_dir: &Path,
    use_cls: bool,
    idle_seconds: i32,
    img_path: &Path,
) -> Result<String, String> {
    let _guard = pipe_lock().lock().await;

    let mut need_restart = false;
    let mut ping_ok = false;
    if let Some(ping_reply) = send_pipe_json_timeout(
        r#"{"cmd":"ping"}"#,
        PIPE_PING_CONNECT_TIMEOUT,
        PIPE_PING_IO_TIMEOUT,
    )
    .await
    {
        ping_ok = true;
        if let Ok(doc) = serde_json::from_str::<Value>(&ping_reply) {
            let cur_dir = doc.get("modelDir").and_then(|v| v.as_str()).unwrap_or("");
            let cur_cls = doc.get("useCls").and_then(|v| v.as_bool()).unwrap_or(false);
            if !cur_dir.eq_ignore_ascii_case(&model_dir.to_string_lossy()) || cur_cls != use_cls {
                need_restart = true;
            }
        } else {
            need_restart = true;
        }
    }

    if need_restart {
        shutdown_worker().await;
        ping_ok = false;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    if !ping_ok {
        let pipe_name = session_pipe_name();
        let parent_pid = std::process::id();
        let spawn_res = Command::new(worker_exe)
            .current_dir(ort_dll.parent().unwrap_or_else(|| Path::new(".")))
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args([
                "--ocr-worker",
                &format!("--ort-dll={}", ort_dll.display()),
                &format!("--pipe={pipe_name}"),
                &format!("--parent-pid={parent_pid}"),
                &format!("--idle-seconds={idle_seconds}"),
                &format!("--model-dir={}", model_dir.display()),
                &format!("--use-cls={}", if use_cls { "1" } else { "0" }),
            ])
            .spawn();
        if let Err(e) = spawn_res {
            logger::log(format!("Failed to spawn Rust --ocr-worker: {e}"));
            return Err(format!("无法启动离线 OCR 子进程：{e}"));
        }
    }

    let req = json!({
        "cmd": "ocr",
        "image": img_path.to_string_lossy(),
    })
    .to_string();

    for _ in 0..15 {
        if let Some(reply) =
            send_pipe_json_timeout(&req, PIPE_OCR_CONNECT_TIMEOUT, PIPE_OCR_IO_TIMEOUT).await
        {
            return parse_worker_reply(&reply);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    logger::log("Rust --ocr-worker named pipe response timed out");
    Err("离线 OCR 子进程响应超时".into())
}

/// 后台预热常驻离线 OCR Worker（仅在启用常驻/非用完即退且离线 OCR 就绪时拉起）
pub async fn prewarm_worker(base_dir: &Path, cfg: &AppConfig) {
    let eff_idle = effective_idle_seconds(cfg);
    if eff_idle == 0 {
        return;
    }
    let ort_dll = onnxruntime_dll_path(base_dir);
    if !ort_dll.is_file() {
        return;
    }
    let Ok(worker_exe) = std::env::current_exe() else {
        return;
    };
    let Some(model) = resolve_selected_ocr_model(base_dir, cfg) else {
        return;
    };
    let _guard = pipe_lock().lock().await;
    if send_pipe_json_timeout(
        r#"{"cmd":"ping"}"#,
        PIPE_PING_CONNECT_TIMEOUT,
        PIPE_PING_IO_TIMEOUT,
    )
    .await
    .is_some()
    {
        return;
    }
    let pipe_idle = if eff_idle < 0 { 0 } else { eff_idle };
    let pipe_name = session_pipe_name();
    let parent_pid = std::process::id();
    let _ = Command::new(&worker_exe)
        .current_dir(ort_dll.parent().unwrap_or_else(|| Path::new(".")))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "--ocr-worker",
            &format!("--ort-dll={}", ort_dll.display()),
            &format!("--pipe={pipe_name}"),
            &format!("--parent-pid={parent_pid}"),
            &format!("--idle-seconds={pipe_idle}"),
            &format!("--model-dir={}", model.dir_path.display()),
            &format!("--use-cls={}", if cfg.ocr_use_cls { "1" } else { "0" }),
        ])
        .spawn();
    logger::log(format!(
        "Offline OCR worker prewarmed (model={}, idle={pipe_idle}s)",
        model.display_name
    ));
}

pub async fn shutdown_worker() {
    let _ = send_pipe_json_timeout(
        r#"{"cmd":"quit"}"#,
        PIPE_PING_CONNECT_TIMEOUT,
        PIPE_PING_IO_TIMEOUT,
    )
    .await;
}

async fn send_pipe_json_timeout(
    json_line: &str,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> Option<String> {
    let pipe_path = format!(r"\\.\pipe\{}", session_pipe_name());
    let deadline = Instant::now() + connect_timeout;

    let client = loop {
        match ClientOptions::new().open(&pipe_path) {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                if Instant::now() >= deadline {
                    logger::log("OCR pipe connect timed out (ERROR_PIPE_BUSY)");
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(_) => return None,
        }
    };

    let payload = format!("{json_line}\n");
    let io_fut = async move {
        let mut reader = AsyncBufReader::new(client);
        reader.get_mut().write_all(payload.as_bytes()).await.ok()?;
        reader.get_mut().flush().await.ok()?;
        let mut line = String::new();
        let n = reader.read_line(&mut line).await.ok()?;
        if n == 0 {
            None
        } else {
            Some(line.trim().to_string())
        }
    };

    match tokio::time::timeout(io_timeout, io_fut).await {
        Ok(res) => res,
        Err(_) => {
            logger::log(format!("OCR pipe I/O timed out after {:?}", io_timeout));
            None
        }
    }
}

pub fn parse_worker_reply(json: &str) -> Result<String, String> {
    let doc: Value =
        serde_json::from_str(json).map_err(|e| format!("解析离线 OCR 输出失败：{e}"))?;
    let ok = doc.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let text = doc
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let err = doc
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if ok {
        if text.is_empty() {
            Err("离线 OCR 未检测到文字".into())
        } else {
            Ok(text)
        }
    } else if err.is_empty() {
        Err("离线 OCR 识别失败".into())
    } else {
        Err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_worker_json_and_scan_dir() {
        assert_eq!(
            parse_worker_reply(r#"{"ok":true,"text":"  你好 OCR  "}"#).unwrap(),
            "你好 OCR"
        );
        assert!(parse_worker_reply(r#"{"ok":true,"text":"   "}"#).is_err());
        assert!(parse_worker_reply(r#"{"ok":false,"error":"model missing"}"#).is_err());

        let dir = std::env::temp_dir().join(format!("qt_ocr_scan_{}", Uuid::new_v4()));
        let sub = dir.join("ocr-models").join("PP-OCRv5-mobile");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("det.onnx"), vec![1u8; 2048]).unwrap();
        fs::write(sub.join("rec.onnx"), vec![2u8; 4096]).unwrap();
        fs::write(sub.join("cls.onnx"), vec![3u8; 1024]).unwrap();

        let models = scan_ocr_models(&dir, &[], &[]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].display_name, "PP-OCRv5-mobile");
        assert!(models[0].has_cls());

        let pipe = session_pipe_name();
        assert!(pipe.starts_with(&format!("{PIPE_NAME_PREFIX}{}_", std::process::id())));
        assert!(pipe.len() > PIPE_NAME_PREFIX.len() + 16);

        let _ = fs::remove_dir_all(&dir);
    }
}
