use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::core::logger;
use crate::core::manifest::{ComponentItem, default_components};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DownloadStatus {
    Downloading,
    Extracting,
    Paused,
    Completed,
    Failed,
}

#[derive(Clone, Debug)]
pub struct DownloadSnapshot {
    pub id: String,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub message: String,
    pub(crate) generation: u64,
}

impl DownloadSnapshot {
    pub fn percent(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            ((self.downloaded_bytes as f64 / self.total_bytes as f64) * 100.0).clamp(0.0, 100.0)
                as f32
        }
    }
}

/// 严格解析 HTTP `Content-Range: bytes <start>-<end>/<total|*>` 响应头，返回起始字节偏移 `start`。
pub(crate) fn parse_content_range_start(header_value: &str) -> Option<u64> {
    let trimmed = header_value.trim();
    let rest = trimmed
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("bytes "))
        .and_then(|_| trimmed.get(6..))?;
    let (range_part, total_part) = rest.split_once('/')?;
    let total_part = total_part.trim();
    let total_opt = if total_part == "*" {
        None
    } else {
        Some(total_part.parse::<u64>().ok()?)
    };
    let (start_s, end_s) = range_part.trim().split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if end < start {
        return None;
    }
    if let Some(total) = total_opt
        && end >= total
    {
        return None;
    }
    Some(start)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResumeResponseAction {
    /// 服务端返回 206 且 `Content-Range` 起始偏移严格等于本地 `existing`：安全追加
    Append,
    /// 服务端忽略 `Range`（如返回 200 OK）或本地无缓存：从 0 覆盖重写
    OverwriteFromZero,
    /// 服务端返回 206 但缺少或 `Content-Range` 起始偏移与 `existing` 不匹配：丢弃损坏续传
    Mismatch,
}

pub(crate) fn decide_resume_action(
    status: reqwest::StatusCode,
    existing: u64,
    content_range: Option<&str>,
) -> ResumeResponseAction {
    if existing > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
        match content_range.and_then(parse_content_range_start) {
            Some(start) if start == existing => ResumeResponseAction::Append,
            _ => ResumeResponseAction::Mismatch,
        }
    } else {
        ResumeResponseAction::OverwriteFromZero
    }
}

async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
}

struct TaskControl {
    generation: u64,
    cancel_tx: watch::Sender<bool>,
    pause_requested: bool,
}

/// 锁序统一为 `snapshots` -> `controls`：仅当 `controls[id].generation == my_gen` 时才允许结算状态或返回清理标记，
/// 防止取消后立刻重下时，旧任务延迟退出反杀新任务的 `controls` / `snapshots` / `.part`。
fn finalize_download_task(
    snapshots: &Arc<Mutex<HashMap<String, DownloadSnapshot>>>,
    controls: &Arc<Mutex<HashMap<String, TaskControl>>>,
    id: &str,
    my_gen: u64,
    res: Result<(), String>,
) -> bool {
    let mut map = snapshots.lock().unwrap_or_else(|e| e.into_inner());
    let mut ctrls = controls.lock().unwrap_or_else(|e| e.into_inner());
    let ctrl_is_mine = ctrls.get(id).is_some_and(|c| c.generation == my_gen);
    if !ctrl_is_mine {
        return false;
    }
    let was_paused = ctrls.get(id).is_some_and(|c| c.pause_requested);
    ctrls.remove(id);

    let mut need_cleanup_parts = false;
    if let Some(snap) = map.get_mut(id) {
        if snap.generation != my_gen {
            return false;
        }
        match res {
            Ok(()) => {
                snap.status = DownloadStatus::Completed;
                snap.downloaded_bytes = snap.total_bytes.max(snap.downloaded_bytes);
                snap.message = "安装完成".into();
            }
            Err(e) if e == "__CANCELLED__" => {
                if was_paused {
                    snap.status = DownloadStatus::Paused;
                    snap.message = "已暂停（保留断点续传缓存）".into();
                } else {
                    map.remove(id);
                    need_cleanup_parts = true;
                }
            }
            Err(e) => {
                snap.status = DownloadStatus::Failed;
                snap.message = e;
            }
        }
    } else if matches!(&res, Err(e) if e == "__CANCELLED__") && !was_paused {
        need_cleanup_parts = true;
    }
    need_cleanup_parts
}

/// 主进程后台下载队列：支持双镜像断点续传、暂停保留 `.download-{id}.part`（§6.25）、Zip Slip 防护（§6.29）
pub struct DownloadQueueService {
    base_dir: PathBuf,
    snapshots: Arc<Mutex<HashMap<String, DownloadSnapshot>>>,
    controls: Arc<Mutex<HashMap<String, TaskControl>>>,
    next_gen: AtomicU64,
    http: reqwest::Client,
}

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

impl DownloadQueueService {
    pub fn new(base_dir: PathBuf) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(BROWSER_USER_AGENT)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|e| {
                logger::log(format!("Failed to build downloader http client: {e}"));
                reqwest::Client::new()
            });
        Self {
            base_dir,
            snapshots: Arc::new(Mutex::new(HashMap::new())),
            controls: Arc::new(Mutex::new(HashMap::new())),
            next_gen: AtomicU64::new(1),
            http,
        }
    }

    pub fn get_snapshots(&self) -> Vec<DownloadSnapshot> {
        let mut list: Vec<_> = self
            .snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn part_path(&self, id: &str) -> PathBuf {
        self.base_dir.join(format!(".download-{id}.part"))
    }

    pub fn start_or_resume(&self, id: &str, source: &str, runtime: &tokio::runtime::Handle) {
        let Some(item) = default_components().into_iter().find(|c| c.id == id) else {
            return;
        };

        // 在同一临界区（锁序 snapshots -> controls）内防重入、分配单调递增代次并注册控制句柄
        let (my_gen, cancel_rx) = {
            let mut map = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = map.get(id)
                && matches!(
                    snap.status,
                    DownloadStatus::Downloading | DownloadStatus::Extracting
                )
            {
                return;
            }
            let my_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let mut ctrls = self.controls.lock().unwrap_or_else(|e| e.into_inner());
            ctrls.insert(
                id.to_string(),
                TaskControl {
                    generation: my_gen,
                    cancel_tx,
                    pause_requested: false,
                },
            );
            map.insert(
                id.to_string(),
                DownloadSnapshot {
                    id: item.id.clone(),
                    status: DownloadStatus::Downloading,
                    downloaded_bytes: 0,
                    total_bytes: item.size_bytes,
                    message: "准备连接…".into(),
                    generation: my_gen,
                },
            );
            (my_gen, cancel_rx)
        };

        let base_dir = self.base_dir.clone();
        let snapshots = self.snapshots.clone();
        let controls = self.controls.clone();
        let http = self.http.clone();
        let source_owned = source.to_string();

        runtime.spawn(async move {
            let res = run_download_item(
                &http,
                &base_dir,
                &item,
                &source_owned,
                my_gen,
                &snapshots,
                cancel_rx,
            )
            .await;

            let need_cleanup_parts =
                finalize_download_task(&snapshots, &controls, &item.id, my_gen, res);
            if need_cleanup_parts {
                let bd = base_dir.clone();
                let it = item.clone();
                let snaps = snapshots.clone();
                let ctrls = controls.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let map = snaps.lock().unwrap_or_else(|e| e.into_inner());
                    let c = ctrls.lock().unwrap_or_else(|e| e.into_inner());
                    if !map.contains_key(&it.id) && !c.contains_key(&it.id) {
                        cleanup_item_parts(&bd, &it);
                    }
                })
                .await;
            }
        });
    }

    /// 暂停下载：保留 `.download-{id}.part`（§6.25）
    pub fn pause(&self, id: &str) {
        if let Ok(mut ctrls) = self.controls.lock()
            && let Some(ctrl) = ctrls.get_mut(id)
        {
            ctrl.pause_requested = true;
            let _ = ctrl.cancel_tx.send(true);
        }
    }

    /// 取消下载：若任务运行中则先发取消信号，由任务退出释放句柄后清理全部单/多文件 `.part`；
    /// 若任务已暂停/结束则立即清理全部 `.part` 文件。
    pub fn cancel(&self, id: &str) {
        let had_active = {
            let mut map = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(id);
            let mut ctrls = self.controls.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ctrl) = ctrls.get_mut(id) {
                ctrl.pause_requested = false;
                let _ = ctrl.cancel_tx.send(true);
                true
            } else {
                false
            }
        };
        if !had_active {
            if let Some(item) = default_components().into_iter().find(|c| c.id == id) {
                cleanup_item_parts(&self.base_dir, &item);
            } else {
                let _ = fs::remove_file(self.part_path(id));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_download_item(
    http: &reqwest::Client,
    base_dir: &Path,
    item: &ComponentItem,
    source: &str,
    my_gen: u64,
    snapshots: &Arc<Mutex<HashMap<String, DownloadSnapshot>>>,
    cancel_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let target_dir = base_dir.join(&item.target);
    let mk_dir = target_dir.clone();
    tokio::task::spawn_blocking(move || fs::create_dir_all(&mk_dir))
        .await
        .map_err(|e| format!("创建目标目录任务异常：{e}"))?
        .map_err(|e| format!("创建目标目录失败：{e}"))?;

    if item.archive_kind.eq_ignore_ascii_case("multi") && !item.files.is_empty() {
        let mut completed_prefix = 0u64;
        for (idx, f) in item.files.iter().enumerate() {
            let urls = if source.eq_ignore_ascii_case("cn") {
                vec![f.mirror_url.clone(), f.url.clone()]
            } else {
                vec![f.url.clone(), f.mirror_url.clone()]
            };
            let part = target_dir.join(format!(".download-{}-{idx}.part", item.id));
            download_with_resume(
                http,
                &urls,
                &part,
                &item.id,
                &f.file_name,
                f.size_bytes,
                completed_prefix,
                item.size_bytes,
                my_gen,
                snapshots,
                cancel_rx.clone(),
            )
            .await?;
            if !f.sha256.is_empty() {
                let p_sha = part.clone();
                let exp = f.sha256.clone();
                let sha_res = tokio::task::spawn_blocking(move || verify_sha256(&p_sha, &exp))
                    .await
                    .map_err(|e| format!("校验线程异常：{e}"))?;
                if let Err(err) = sha_res {
                    let del = part.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = fs::remove_file(&del);
                    })
                    .await;
                    return Err(err);
                }
            }
            let dst = target_dir.join(&f.file_name);
            let p_mv = part.clone();
            tokio::task::spawn_blocking(move || crate::core::config::atomic_replace(&p_mv, &dst))
                .await
                .map_err(|e| format!("保存文件线程异常：{e}"))?
                .map_err(|e| format!("保存文件失败：{e}"))?;
            completed_prefix += f.size_bytes;
        }
        return Ok(());
    }

    let part = base_dir.join(format!(".download-{}.part", item.id));
    let urls = item.ordered_urls(source);
    let expected_name = if item.archive_kind.eq_ignore_ascii_case("zip") {
        format!("{}.zip", item.id)
    } else if !item.check_file.is_empty() {
        item.check_file.clone()
    } else {
        format!("{}.gguf", item.id)
    };
    download_with_resume(
        http,
        &urls,
        &part,
        &item.id,
        &expected_name,
        item.size_bytes,
        0,
        item.size_bytes,
        my_gen,
        snapshots,
        cancel_rx,
    )
    .await?;

    if !item.sha256.is_empty() {
        let p_sha = part.clone();
        let exp = item.sha256.clone();
        let sha_res = tokio::task::spawn_blocking(move || verify_sha256(&p_sha, &exp))
            .await
            .map_err(|e| format!("校验线程异常：{e}"))?;
        if let Err(err) = sha_res {
            let del = part.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::remove_file(&del);
            })
            .await;
            return Err(err);
        }
    }

    if item.archive_kind.eq_ignore_ascii_case("zip") {
        if let Some(snap) = snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&item.id)
            && snap.generation == my_gen
        {
            snap.status = DownloadStatus::Extracting;
            snap.message = "正在安全解压…".into();
        }
        let part_clone = part.clone();
        let dst_dir = target_dir.clone();
        tokio::task::spawn_blocking(move || extract_zip_safely(&part_clone, &dst_dir))
            .await
            .map_err(|e| format!("解压线程异常：{e}"))??;
        let del_part = part;
        let _ = tokio::task::spawn_blocking(move || {
            let _ = fs::remove_file(&del_part);
        })
        .await;
    } else {
        let fname = if !item.check_file.is_empty() {
            item.check_file.clone()
        } else {
            format!("{}.gguf", item.id)
        };
        let dst = target_dir.join(fname);
        let p_mv = part;
        tokio::task::spawn_blocking(move || crate::core::config::atomic_replace(&p_mv, &dst))
            .await
            .map_err(|e| format!("落盘线程异常：{e}"))?
            .map_err(|e| format!("落盘模型失败：{e}"))?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_with_resume(
    http: &reqwest::Client,
    urls: &[String],
    part_path: &Path,
    item_id: &str,
    expected_file_name: &str,
    expected_file_size: u64,
    base_offset: u64,
    total_hint: u64,
    my_gen: u64,
    snapshots: &Arc<Mutex<HashMap<String, DownloadSnapshot>>>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut last_err = String::from("没有可用的下载地址");
    for url in urls.iter().filter(|u| !u.trim().is_empty()) {
        // 每个镜像最多尝试 2 次（用于 416 / Content-Range 不匹配清理损坏 .part 后从 0 重下）
        for attempt in 0..2 {
            if *cancel_rx.borrow() {
                return Err("__CANCELLED__".into());
            }
            let meta_path = part_path.to_path_buf();
            let existing = tokio::task::spawn_blocking(move || {
                fs::metadata(&meta_path).map(|m| m.len()).unwrap_or(0)
            })
            .await
            .unwrap_or(0);
            let mut req = http.get(url);
            if existing > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
            }

            let send_res = tokio::select! {
                biased;
                _ = wait_cancelled(&mut cancel_rx) => return Err("__CANCELLED__".into()),
                r = req.send() => r,
            };
            let resp = match send_res {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("连接失败：{e}");
                    break;
                }
            };

            let status = resp.status();
            if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && existing > 0 {
                if expected_file_size > 0 && existing == expected_file_size {
                    let vp = part_path.to_path_buf();
                    let en = expected_file_name.to_string();
                    let valid = tokio::task::spawn_blocking(move || validate_downloaded_file(&vp, &en))
                        .await
                        .unwrap_or(Err("校验线程异常".into()));
                    if valid.is_ok() {
                        return Ok(());
                    }
                }
                // 416 但长度不匹配或内容损坏：删除 .part 后从 0 重试，避免死循环
                let del = part_path.to_path_buf();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = fs::remove_file(&del);
                })
                .await;
                last_err = "断点偏移越界（HTTP 416），已清理缓存重下".into();
                if attempt == 0 {
                    continue;
                }
                break;
            }
            if !status.is_success() {
                last_err = format!("服务器返回 HTTP {}", status.as_u16());
                break;
            }

            let is_text_expected = expected_file_name.to_ascii_lowercase().ends_with(".txt");
            if !is_text_expected
                && let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE)
                && ct
                    .to_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains("text/html")
            {
                last_err = "镜像返回 HTML 错误页，切换备用源".into();
                break;
            }

            let content_range = resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok());
            let append = match decide_resume_action(status, existing, content_range) {
                ResumeResponseAction::Append => true,
                ResumeResponseAction::OverwriteFromZero => false,
                ResumeResponseAction::Mismatch => {
                    let del = part_path.to_path_buf();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = fs::remove_file(&del);
                    })
                    .await;
                    last_err = "断点续传 Content-Range 偏移不匹配，已清理缓存重下".into();
                    if attempt == 0 {
                        continue;
                    }
                    break;
                }
            };
            let mut written = if append { existing } else { 0 };
            let content_len = resp.content_length().unwrap_or(0);
            let expected_stream_total = if content_len > 0 {
                if append {
                    existing + content_len
                } else {
                    content_len
                }
            } else {
                0
            };
            let total = if total_hint > 0 {
                total_hint
            } else {
                base_offset + expected_stream_total
            };

            // 将磁盘写盘移至独立 blocking 线程，通过有界通道背压，不阻塞 2 线程 Tokio worker
            let (wr_tx, mut wr_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
            let writer_path = part_path.to_path_buf();
            let writer_handle = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut file = if append {
                    OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&writer_path)
                        .map_err(|e| format!("打开缓存文件失败：{e}"))?
                } else {
                    File::create(&writer_path).map_err(|e| format!("创建缓存文件失败：{e}"))?
                };
                while let Some(buf) = wr_rx.blocking_recv() {
                    file.write_all(&buf)
                        .map_err(|e| format!("写入磁盘失败：{e}"))?;
                }
                file.flush().map_err(|e| format!("刷新缓存失败：{e}"))?;
                Ok(())
            });

            let mut stream = resp.bytes_stream();
            let mut stream_err: Option<String> = None;
            loop {
                let next_item = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        stream_err = Some("__CANCELLED__".into());
                        break;
                    }
                    item = stream.next() => item,
                };
                let Some(chunk) = next_item else {
                    break;
                };
                let bytes = match chunk {
                    Ok(b) => b,
                    Err(e) => {
                        stream_err = Some(format!("下载中断：{e}"));
                        break;
                    }
                };
                let len = bytes.len() as u64;
                let send_ok = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        stream_err = Some("__CANCELLED__".into());
                        break;
                    }
                    r = wr_tx.send(bytes.to_vec()) => r.is_ok(),
                };
                if !send_ok {
                    break;
                }
                written += len;
                if let Some(snap) = snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(item_id)
                    && snap.generation == my_gen
                {
                    snap.downloaded_bytes = base_offset + written;
                    snap.total_bytes = total;
                    snap.message = format!(
                        "{:.1} / {:.1} MB",
                        snap.downloaded_bytes as f64 / (1024.0 * 1024.0),
                        snap.total_bytes.max(1) as f64 / (1024.0 * 1024.0)
                    );
                }
            }
            drop(wr_tx);
            let write_res = writer_handle
                .await
                .map_err(|e| format!("写盘线程异常：{e}"))?;
            if let Some(e) = stream_err {
                if e == "__CANCELLED__" {
                    return Err(e);
                }
                // 中途断流不直接终结，保留已写入 .part 并切备用镜像续传
                last_err = e;
                break;
            }
            write_res?;

            if expected_stream_total > 0 && written < expected_stream_total {
                last_err = format!(
                    "下载流提前结束（仅接收 {written} / {expected_stream_total} 字节），尝试备用镜像"
                );
                break;
            }
            if written == 0 {
                last_err = "下载结果为空文件，尝试备用镜像".into();
                break;
            }

            let vp = part_path.to_path_buf();
            let en = expected_file_name.to_string();
            let valid = tokio::task::spawn_blocking(move || validate_downloaded_file(&vp, &en))
                .await
                .map_err(|e| format!("文件头校验线程异常：{e}"))?;
            if let Err(e) = valid {
                let del = part_path.to_path_buf();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = fs::remove_file(&del);
                })
                .await;
                last_err = e;
                break;
            }
            return Ok(());
        }
    }
    Err(last_err)
}

/// 清理某个组件对应的全部单文件与多文件 `.part` 缓存
pub fn cleanup_item_parts(base_dir: &Path, item: &ComponentItem) {
    let _ = fs::remove_file(base_dir.join(format!(".download-{}.part", item.id)));
    if !item.files.is_empty() {
        let target_dir = base_dir.join(&item.target);
        for idx in 0..item.files.len() {
            let _ = fs::remove_file(target_dir.join(format!(".download-{}-{idx}.part", item.id)));
        }
    }
}

/// 校验下载文件头部：拒绝 HTML 错误页，并对 `.gguf` / `.zip` 强制验证文件魔数
pub fn validate_downloaded_file(path: &Path, expected_file_name: &str) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("打开校验文件失败：{e}"))?;
    let mut head = [0u8; 512];
    let n = f.read(&mut head).map_err(|e| format!("读取文件头失败：{e}"))?;
    if n == 0 {
        return Err("下载文件为空".into());
    }
    let lower_name = expected_file_name.to_ascii_lowercase();
    if !lower_name.ends_with(".txt") {
        let prefix = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
        let trimmed = prefix.trim_start();
        if trimmed.starts_with("<!doctype")
            || trimmed.starts_with("<html")
            || trimmed.starts_with("<head")
            || trimmed.starts_with("<title")
            || trimmed.contains("<html")
        {
            return Err("下载内容为 HTML 错误页而非目标文件".into());
        }
    }
    if lower_name.ends_with(".gguf") && (n < 4 || &head[..4] != b"GGUF") {
        return Err("GGUF 文件魔数校验失败（非有效 GGUF 模型）".into());
    }
    if lower_name.ends_with(".zip") && (n < 2 || &head[..2] != b"PK") {
        return Err("ZIP 压缩包魔数校验失败（非有效 ZIP 文件）".into());
    }
    Ok(())
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("读取校验文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("计算 SHA256 失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut actual, "{b:02x}");
    }
    if actual.eq_ignore_ascii_case(expected_hex.trim()) {
        Ok(())
    } else {
        Err(format!("SHA256 校验不通过（实际 {actual}）"))
    }
}

/// 严格防 Zip Slip 路径穿越的安全解压（防回退 §6.29）
pub fn extract_zip_safely(zip_path: &Path, target_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(target_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let canon_target = fs::canonicalize(target_dir)
        .map_err(|e| format!("解析目标目录失败：{e}"))?;

    let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("无效的 ZIP 压缩包：{e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩条目失败：{e}"))?;
        let raw_name = entry.name().replace('\\', "/");
        let rel = Path::new(&raw_name);

        // 显式拒绝任何包含 .. 或根路径/盘符的非法条目（Zip Slip）
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!("检测到非法压缩包路径穿越：{raw_name}"));
                }
                _ => {}
            }
        }

        let out_path = canon_target.join(rel);
        if !out_path.starts_with(&canon_target) {
            return Err(format!("压缩包条目越界：{raw_name}"));
        }

        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| format!("创建目录失败：{e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建父目录失败：{e}"))?;
            }
            let mut dst = File::create(&out_path).map_err(|e| format!("解压写出失败：{e}"))?;
            io::copy(&mut entry, &mut dst).map_err(|e| format!("解压复制失败：{e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extract_zip_safely_blocks_zip_slip_and_extracts_valid_files() {
        let dir = std::env::temp_dir().join(format!("qt_zip_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // 1. 构造恶意路径穿越包
        let bad_zip = dir.join("evil.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let out_bad = dir.join("out_bad");
        assert!(extract_zip_safely(&bad_zip, &out_bad).is_err());

        // 2. 构造合法包
        let ok_zip = dir.join("ok.zip");
        {
            let f = File::create(&ok_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("sub/hello.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"quicktrans").unwrap();
            zw.finish().unwrap();
        }
        let out_ok = dir.join("out_ok");
        extract_zip_safely(&ok_zip, &out_ok).unwrap();
        assert_eq!(
            fs::read_to_string(out_ok.join("sub/hello.txt")).unwrap(),
            "quicktrans"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_downloaded_file_checks_html_gguf_and_zip_magic() {
        let dir = std::env::temp_dir().join(format!("qt_dl_val_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let html = dir.join("err.part");
        fs::write(&html, b"<!DOCTYPE html><html><body>404</body></html>").unwrap();
        assert!(validate_downloaded_file(&html, "model.gguf").is_err());
        assert!(validate_downloaded_file(&html, "engine.zip").is_err());

        let bad_gguf = dir.join("bad.gguf.part");
        fs::write(&bad_gguf, b"NOT_GGUF_DATA").unwrap();
        assert!(validate_downloaded_file(&bad_gguf, "model.gguf").is_err());

        let ok_gguf = dir.join("ok.gguf.part");
        fs::write(&ok_gguf, b"GGUF\x03\x00\x00\x00").unwrap();
        assert!(validate_downloaded_file(&ok_gguf, "model.gguf").is_ok());

        let ok_zip = dir.join("ok.zip.part");
        fs::write(&ok_zip, b"PK\x03\x04dummy").unwrap();
        assert!(validate_downloaded_file(&ok_zip, "engine.zip").is_ok());

        let ok_txt = dir.join("dict.txt.part");
        fs::write(&ok_txt, b"<html>allowed in txt").unwrap();
        assert!(validate_downloaded_file(&ok_txt, "ppocrv6_dict.txt").is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_item_parts_removes_single_and_multi_part_files() {
        let dir = std::env::temp_dir().join(format!("qt_dl_clean_{}", uuid::Uuid::new_v4()));
        let item = default_components()
            .into_iter()
            .find(|c| c.id == "ocr-ppocrv6-small")
            .unwrap();
        let target_dir = dir.join(&item.target);
        fs::create_dir_all(&target_dir).unwrap();

        let single_part = dir.join(format!(".download-{}.part", item.id));
        fs::write(&single_part, b"1").unwrap();
        for idx in 0..item.files.len() {
            fs::write(
                target_dir.join(format!(".download-{}-{idx}.part", item.id)),
                b"part",
            )
            .unwrap();
        }
        cleanup_item_parts(&dir, &item);
        assert!(!single_part.exists());
        for idx in 0..item.files.len() {
            assert!(!target_dir.join(format!(".download-{}-{idx}.part", item.id)).exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_range_validation_and_200_fallback() {
        assert_eq!(parse_content_range_start("bytes 100-199/200"), Some(100));
        assert_eq!(parse_content_range_start("BYTES 100-199/*"), Some(100));
        assert_eq!(parse_content_range_start("bytes 0-0/1"), Some(0));
        assert_eq!(parse_content_range_start("bytes */200"), None);
        assert_eq!(parse_content_range_start("bytes 100-50/200"), None);
        assert_eq!(parse_content_range_start("bytes 100-200/200"), None);
        assert_eq!(parse_content_range_start("invalid"), None);

        assert_eq!(
            decide_resume_action(
                reqwest::StatusCode::PARTIAL_CONTENT,
                100,
                Some("bytes 100-199/200")
            ),
            ResumeResponseAction::Append
        );
        assert_eq!(
            decide_resume_action(
                reqwest::StatusCode::PARTIAL_CONTENT,
                100,
                Some("bytes 0-199/200")
            ),
            ResumeResponseAction::Mismatch
        );
        assert_eq!(
            decide_resume_action(reqwest::StatusCode::PARTIAL_CONTENT, 100, None),
            ResumeResponseAction::Mismatch
        );
        assert_eq!(
            decide_resume_action(reqwest::StatusCode::OK, 100, None),
            ResumeResponseAction::OverwriteFromZero
        );
        assert_eq!(
            decide_resume_action(reqwest::StatusCode::OK, 0, None),
            ResumeResponseAction::OverwriteFromZero
        );
    }

    #[test]
    fn stale_generation_finalize_does_not_clobber_new_task() {
        let dir = std::env::temp_dir().join(format!("qt_dl_gen_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let id = "test-item";
        let part = dir.join(format!(".download-{id}.part"));
        fs::write(&part, b"new-task-bytes").unwrap();

        let snapshots = Arc::new(Mutex::new(HashMap::new()));
        let controls = Arc::new(Mutex::new(HashMap::new()));
        let (tx2, _rx2) = watch::channel(false);

        controls.lock().unwrap().insert(
            id.to_string(),
            TaskControl {
                generation: 2,
                cancel_tx: tx2,
                pause_requested: false,
            },
        );
        snapshots.lock().unwrap().insert(
            id.to_string(),
            DownloadSnapshot {
                id: id.to_string(),
                status: DownloadStatus::Downloading,
                downloaded_bytes: 512,
                total_bytes: 1024,
                message: "downloading".into(),
                generation: 2,
            },
        );

        // 旧代次 1 无论取消、失败还是成功退出，都严禁修改/删除新代次 2 的控制句柄、快照或 .part
        assert!(!finalize_download_task(
            &snapshots,
            &controls,
            id,
            1,
            Err("__CANCELLED__".into())
        ));
        assert!(!finalize_download_task(
            &snapshots,
            &controls,
            id,
            1,
            Err("old error".into())
        ));
        assert!(!finalize_download_task(&snapshots, &controls, id, 1, Ok(())));
        assert_eq!(controls.lock().unwrap().get(id).unwrap().generation, 2);
        let snap = snapshots.lock().unwrap().get(id).unwrap().clone();
        assert_eq!(snap.generation, 2);
        assert_eq!(snap.status, DownloadStatus::Downloading);
        assert!(part.exists());

        // 当前代次 2 取消退出后才正常移除控制句柄并标记需清理 .part
        snapshots.lock().unwrap().remove(id);
        assert!(finalize_download_task(
            &snapshots,
            &controls,
            id,
            2,
            Err("__CANCELLED__".into())
        ));
        assert!(controls.lock().unwrap().get(id).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_with_resume_cancels_immediately_when_server_stalls() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("qt_dl_stall_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let elapsed = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            // 服务端接受连接后永久挂起不响应，模拟网络卡死
            let _server = tokio::spawn(async move {
                if let Ok((_sock, _)) = listener.accept().await {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            });

            let http = reqwest::Client::builder()
                .read_timeout(Duration::from_secs(30))
                .build()
                .unwrap();
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let snapshots = Arc::new(Mutex::new(HashMap::new()));
            let urls = vec![format!("http://{addr}/stall.gguf")];
            let part = dir.join(".download-stall.part");

            let cancel_task = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let _ = cancel_tx.send(true);
            });
            let t0 = std::time::Instant::now();
            let res = download_with_resume(
                &http,
                &urls,
                &part,
                "stall",
                "stall.gguf",
                100,
                0,
                100,
                1,
                &snapshots,
                cancel_rx,
            )
            .await;
            let _ = cancel_task.await;
            assert_eq!(res, Err("__CANCELLED__".into()));
            t0.elapsed()
        });

        assert!(
            elapsed < Duration::from_secs(2),
            "cancellation stalled for {elapsed:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
