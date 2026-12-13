use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use jiff::Zoned;

const MAX_LOG_BYTES: u64 = 1_000_000;

static LOG_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();
static LOG_GATE: Mutex<()> = Mutex::new(());

/// 初始化全局 `quicktrans.log` 路径并安装 panic 钩子
pub fn init(base_dir: &Path) {
    let path = base_dir.join("quicktrans.log");
    let slot = LOG_PATH.get_or_init(|| Mutex::new(path.clone()));
    {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = path;
    }

    static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();
    PANIC_HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log(format!("PANIC: {info}"));
            prev(info);
        }));
    });
}

fn current_log_path() -> PathBuf {
    if let Some(slot) = LOG_PATH.get() {
        slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("quicktrans.log")))
            .unwrap_or_else(|| PathBuf::from("quicktrans.log"))
    }
}

/// 写入一行带本地毫秒时间戳的日志到 `quicktrans.log`（>1 MB 自动滚动为 `.1`）
pub fn log(message: impl AsRef<str>) {
    let path = current_log_path();
    log_to(&path, message.as_ref());
}

pub fn log_to(path: &Path, message: &str) {
    let _guard = LOG_GATE.lock().unwrap_or_else(|e| e.into_inner());
    write_line_locked(path, message, MAX_LOG_BYTES);
}

fn format_timestamp() -> String {
    let dt = Zoned::now().datetime();
    let ms = dt.subsec_nanosecond() / 1_000_000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        dt.hour(),
        dt.minute(),
        dt.second(),
        ms
    )
}

fn write_line_locked(path: &Path, message: &str, max_bytes: u64) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() > max_bytes
    {
        let mut rotated = path.as_os_str().to_os_string();
        rotated.push(".1");
        let rotated_path = PathBuf::from(rotated);
        let _ = fs::remove_file(&rotated_path);
        let _ = fs::rename(path, &rotated_path);
    }

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let line = format!("{}  {}\r\n", format_timestamp(), message);
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logger_writes_timestamp_and_rotates_over_limit() {
        let dir = std::env::temp_dir().join(format!("qt_log_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("quicktrans.log");

        {
            let _g = LOG_GATE.lock().unwrap_or_else(|e| e.into_inner());
            write_line_locked(&path, "first entry", 64);
            write_line_locked(&path, "second entry with enough bytes to exceed 64 bytes limit", 64);
            write_line_locked(&path, "third entry after rotation", 64);
        }

        let rotated = dir.join("quicktrans.log.1");
        assert!(rotated.exists(), "expected rotated quicktrans.log.1");
        let current = fs::read_to_string(&path).expect("read current log");
        assert!(current.contains("third entry after rotation"));
        // 校验 HH:mm:ss.fff 格式前缀
        let first_line = current.lines().next().expect("non-empty log");
        assert_eq!(first_line.as_bytes().get(2), Some(&b':'));
        assert_eq!(first_line.as_bytes().get(5), Some(&b':'));
        assert_eq!(first_line.as_bytes().get(8), Some(&b'.'));

        let _ = fs::remove_dir_all(&dir);
    }
}
