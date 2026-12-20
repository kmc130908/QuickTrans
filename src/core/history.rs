use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use jiff::Zoned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::PCWSTR;

use crate::core::config::{atomic_replace, strip_json_nulls};
use crate::core::logger;

#[cfg(test)]
const DEFAULT_MAX_ITEMS: usize = 100;
const MUTEX_HISTORY_NAME: &str = "Local\\QuickTrans_History_v1";
const MUTEX_OCR_HISTORY_NAME: &str = "Local\\QuickTrans_OcrHistory_v1";
const MUTEX_TIMEOUT_MS: u32 = 3000;

static TRANS_GATE: Mutex<()> = Mutex::new(());
static OCR_GATE: Mutex<()> = Mutex::new(());
static HISTORY_REVISION: AtomicU64 = AtomicU64::new(0);

/// 每次翻译或 OCR 历史发生增删改清时自增，供 HistoryWindow 零磁盘开销实时自动刷新。
pub fn revision() -> u64 {
    HISTORY_REVISION.load(Ordering::Acquire)
}

fn bump_revision() {
    HISTORY_REVISION.fetch_add(1, Ordering::Release);
}

struct NamedMutexGuard {
    handle: Option<HANDLE>,
    acquired: bool,
}

impl NamedMutexGuard {
    fn lock(name: &str) -> Self {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, PCWSTR(wide.as_ptr())) else {
                return Self {
                    handle: None,
                    acquired: false,
                };
            };
            let wait = WaitForSingleObject(handle, MUTEX_TIMEOUT_MS);
            let acquired = wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED;
            if !acquired {
                logger::log(format!("Named mutex wait timed out: {name}"));
            }
            Self {
                handle: Some(handle),
                acquired,
            }
        }
    }
}

impl Drop for NamedMutexGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            unsafe {
                if self.acquired {
                    let _ = ReleaseMutex(handle);
                }
                let _ = CloseHandle(handle);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct HistoryItem {
    pub id: String,
    pub time: String,
    pub source: String,
    pub result: String,
    pub target: String,
    pub mode: String,
    pub engine: String,
}

impl Default for HistoryItem {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().simple().to_string(),
            time: now_iso_local(),
            source: String::new(),
            result: String::new(),
            target: String::new(),
            mode: "translate".into(),
            engine: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct OcrHistoryItem {
    pub id: String,
    pub time: String,
    pub text: String,
    pub engine: String,
}

impl Default for OcrHistoryItem {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().simple().to_string(),
            time: now_iso_local(),
            text: String::new(),
            engine: String::new(),
        }
    }
}

fn now_iso_local() -> String {
    let z = Zoned::now();
    let dt = z.datetime();
    let total_secs = z.offset().seconds();
    let sign = if total_secs < 0 { '-' } else { '+' };
    let abs_secs = total_secs.unsigned_abs();
    let off_h = abs_secs / 3600;
    let off_m = (abs_secs % 3600) / 60;
    let frac_7 = dt.subsec_nanosecond() / 100;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:07}{}{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        frac_7,
        sign,
        off_h,
        off_m
    )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

enum LoadOutcome<T> {
    Loaded(Vec<T>),
    Corrupt,
    IoError,
}

fn backup_corrupt_history(path: &Path) {
    if path.exists() {
        let mut os = path.as_os_str().to_os_string();
        os.push(".bad");
        let bad = PathBuf::from(os);
        if !bad.exists() {
            let _ = fs::copy(path, &bad);
            logger::log(format!("Backed up corrupt history to {}", bad.display()));
        }
    }
}

fn load_core_checked<T: for<'de> Deserialize<'de>>(path: &Path) -> LoadOutcome<T> {
    if !path.exists() {
        return LoadOutcome::Loaded(Vec::new());
    }
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return LoadOutcome::Loaded(Vec::new()),
        Err(e) => {
            logger::log(format!("History read failed ({}): {e}", path.display()));
            return LoadOutcome::IoError;
        }
    };
    let raw = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(e) => {
            logger::log(format!("History invalid UTF-8 ({}): {e}", path.display()));
            backup_corrupt_history(path);
            return LoadOutcome::Corrupt;
        }
    };
    let content = raw.trim_start_matches('\u{feff}');
    if content.trim().is_empty() {
        return LoadOutcome::Loaded(Vec::new());
    }
    let mut val: Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(e) => {
            logger::log(format!("History JSON corrupt ({}): {e}", path.display()));
            backup_corrupt_history(path);
            return LoadOutcome::Corrupt;
        }
    };
    strip_json_nulls(&mut val);
    match serde_json::from_value::<Vec<T>>(val) {
        Ok(list) => LoadOutcome::Loaded(list),
        Err(e) => {
            logger::log(format!(
                "History schema parse failed ({}): {e}",
                path.display()
            ));
            backup_corrupt_history(path);
            LoadOutcome::Corrupt
        }
    }
}

fn load_core<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    match load_core_checked(path) {
        LoadOutcome::Loaded(list) => list,
        LoadOutcome::Corrupt | LoadOutcome::IoError => Vec::new(),
    }
}

fn save_core<T: Serialize>(path: &Path, list: &[T]) {
    let Ok(json) = serde_json::to_string_pretty(list) else {
        return;
    };
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    for attempt in 0..3 {
        match fs::write(&tmp, &json).and_then(|_| atomic_replace(&tmp, path)) {
            Ok(()) => return,
            Err(e) => {
                if attempt == 2 {
                    logger::log(format!("History save failed ({}): {e}", path.display()));
                } else {
                    thread::sleep(Duration::from_millis(30));
                }
            }
        }
    }
    let _ = fs::remove_file(&tmp);
}

pub fn load_from(path: &Path) -> Vec<HistoryItem> {
    let _g = TRANS_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_HISTORY_NAME);
    load_core(path)
}

pub fn add_to(
    path: &Path,
    source: &str,
    result: &str,
    target: &str,
    mode: &str,
    engine_label: &str,
    max_items: usize,
) {
    if source.trim().is_empty() || result.trim().is_empty() {
        return;
    }
    let _g = TRANS_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_HISTORY_NAME);
    let mut list = match load_core_checked::<HistoryItem>(path) {
        LoadOutcome::Loaded(v) => v,
        LoadOutcome::Corrupt => Vec::new(),
        LoadOutcome::IoError => return, // 临时 IO 锁定不覆写已有历史
    };
    let norm_source = truncate_chars(source, 2000);
    let norm_result = truncate_chars(result, 4000);

    if let Some(first) = list.first_mut()
        && first.source == norm_source
        && first.target == target
        && first.mode == mode
    {
        first.result = norm_result;
        first.engine = engine_label.to_string();
        first.time = now_iso_local();
    } else {
        list.insert(
            0,
            HistoryItem {
                id: Uuid::new_v4().simple().to_string(),
                time: now_iso_local(),
                source: norm_source,
                result: norm_result,
                target: target.to_string(),
                mode: mode.to_string(),
                engine: engine_label.to_string(),
            },
        );
    }
    list.truncate(max_items.max(1));
    save_core(path, &list);
    bump_revision();
}

pub fn delete_from(path: &Path, id: &str) {
    let _g = TRANS_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_HISTORY_NAME);
    let LoadOutcome::Loaded(mut list) = load_core_checked::<HistoryItem>(path) else {
        return;
    };
    let before = list.len();
    list.retain(|x| x.id != id);
    if list.len() != before {
        save_core(path, &list);
        bump_revision();
    }
}

pub fn clear_at(path: &Path) {
    let _g = TRANS_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_HISTORY_NAME);
    let _ = fs::remove_file(path);
    bump_revision();
}

pub fn load_ocr_from(path: &Path) -> Vec<OcrHistoryItem> {
    let _g = OCR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_OCR_HISTORY_NAME);
    load_core(path)
}

pub fn add_ocr_to(path: &Path, text: &str, engine_label: &str, max_items: usize) {
    if text.trim().is_empty() {
        return;
    }
    let _g = OCR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_OCR_HISTORY_NAME);
    let mut list = match load_core_checked::<OcrHistoryItem>(path) {
        LoadOutcome::Loaded(v) => v,
        LoadOutcome::Corrupt => Vec::new(),
        LoadOutcome::IoError => return,
    };
    let norm_text = truncate_chars(text, 2000);

    if let Some(first) = list.first_mut()
        && first.text == norm_text
    {
        first.engine = engine_label.to_string();
        first.time = now_iso_local();
    } else {
        list.insert(
            0,
            OcrHistoryItem {
                id: Uuid::new_v4().simple().to_string(),
                time: now_iso_local(),
                text: norm_text,
                engine: engine_label.to_string(),
            },
        );
    }
    list.truncate(max_items.max(1));
    save_core(path, &list);
    bump_revision();
}

/// 调低历史记录保留上限后，自动裁切翻译历史与 OCR 历史，仅保留最新 `max_items` 条。
pub fn trim_to_limit(history_path: &Path, ocr_history_path: &Path, max_items: usize) {
    let limit = max_items.max(1);
    let mut changed = false;

    {
        let _g = TRANS_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let _ipc = NamedMutexGuard::lock(MUTEX_HISTORY_NAME);
        if let LoadOutcome::Loaded(mut list) = load_core_checked::<HistoryItem>(history_path)
            && list.len() > limit
        {
            list.truncate(limit);
            save_core(history_path, &list);
            changed = true;
        }
    }

    {
        let _g = OCR_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let _ipc = NamedMutexGuard::lock(MUTEX_OCR_HISTORY_NAME);
        if let LoadOutcome::Loaded(mut list) = load_core_checked::<OcrHistoryItem>(ocr_history_path)
            && list.len() > limit
        {
            list.truncate(limit);
            save_core(ocr_history_path, &list);
            changed = true;
        }
    }

    if changed {
        bump_revision();
    }
}

pub fn delete_ocr_from(path: &Path, id: &str) {
    let _g = OCR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_OCR_HISTORY_NAME);
    let LoadOutcome::Loaded(mut list) = load_core_checked::<OcrHistoryItem>(path) else {
        return;
    };
    let before = list.len();
    list.retain(|x| x.id != id);
    if list.len() != before {
        save_core(path, &list);
        bump_revision();
    }
}

pub fn clear_ocr_at(path: &Path) {
    let _g = OCR_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _ipc = NamedMutexGuard::lock(MUTEX_OCR_HISTORY_NAME);
    let _ = fs::remove_file(path);
    bump_revision();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_dedup_truncate_and_cap_100() {
        let dir = std::env::temp_dir().join(format!("qt_hist_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.json");

        // 连续相同记录应更新首条不重复插入
        add_to(&path, "hello", "你好1", "简体中文", "translate", "Local", DEFAULT_MAX_ITEMS);
        add_to(&path, "hello", "你好2", "简体中文", "translate", "API", DEFAULT_MAX_ITEMS);
        let list = load_from(&path);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].result, "你好2");
        assert_eq!(list[0].engine, "API");

        // 超长文本截断
        let long_src = "a".repeat(2500);
        let long_res = "中".repeat(4500);
        add_to(&path, &long_src, &long_res, "简体中文", "translate", "Local", DEFAULT_MAX_ITEMS);
        let list = load_from(&path);
        assert_eq!(list[0].source.chars().count(), 2001);
        assert_eq!(list[0].result.chars().count(), 4001);

        // 上限 100 条
        for i in 0..110 {
            add_to(
                &path,
                &format!("src_{i}"),
                &format!("res_{i}"),
                "英语",
                "translate",
                "Local",
                DEFAULT_MAX_ITEMS,
            );
        }
        let list = load_from(&path);
        assert_eq!(list.len(), 100);
        assert_eq!(list[0].source, "src_109");

        // 调低上限后自动裁切保留最新 N 条
        let ocr_path = dir.join("ocr_history.json");
        for i in 0..70 {
            add_ocr_to(&ocr_path, &format!("ocr_{i}"), "WinRT", 100);
        }
        trim_to_limit(&path, &ocr_path, 50);
        let trimmed_trans = load_from(&path);
        let trimmed_ocr = load_ocr_from(&ocr_path);
        assert_eq!(trimmed_trans.len(), 50);
        assert_eq!(trimmed_trans[0].source, "src_109");
        assert_eq!(trimmed_ocr.len(), 50);
        assert_eq!(trimmed_ocr[0].text, "ocr_69");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_tolerates_null_fields_and_backs_up_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("qt_hist_null_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.json");

        // 含 null 字段的历史记录不应被清空
        fs::write(
            &path,
            r#"[{"Id":"id1","Time":"2026-12-12T08:00:00+08:00","Source":"hi","Result":"你好","Target":"简体中文","Mode":null,"Engine":null}]"#,
        )
        .unwrap();
        let list = load_from(&path);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].mode, "translate");
        assert_eq!(list[0].engine, "");

        // 写入新记录后时间戳包含本地时区偏移
        add_to(&path, "bye", "再见", "简体中文", "translate", "Local", DEFAULT_MAX_ITEMS);
        let list2 = load_from(&path);
        assert_eq!(list2.len(), 2);
        assert!(
            list2[0].time.contains('+') || list2[0].time.contains('-'),
            "expected timezone offset in {}",
            list2[0].time
        );

        // 损坏 JSON 必须先备份 .bad
        let bad_path = dir.join("ocr_history.json");
        fs::write(&bad_path, "{not valid json").unwrap();
        let ocr = load_ocr_from(&bad_path);
        assert!(ocr.is_empty());
        assert!(dir.join("ocr_history.json.bad").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_utf8_history_backs_up_and_recovers_writable() {
        let dir = std::env::temp_dir().join(format!("qt_hist_gbk_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let hist_path = dir.join("history.json");
        fs::write(&hist_path, b"[{\"Source\":\"\xbc\xf2\xcc\xe5\xff\xfe\"}]").unwrap();
        add_to(
            &hist_path,
            "hello",
            "你好",
            "简体中文",
            "translate",
            "local",
            DEFAULT_MAX_ITEMS,
        );
        assert!(dir.join("history.json.bad").exists());
        let list = load_from(&hist_path);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].source, "hello");

        let ocr_path = dir.join("ocr_history.json");
        fs::write(&ocr_path, b"[{\"Text\":\"\xff\xfe\x80\"}]").unwrap();
        add_ocr_to(&ocr_path, "ocr recovered", "系统 OCR", DEFAULT_MAX_ITEMS);
        assert!(dir.join("ocr_history.json.bad").exists());
        let ocr_list = load_ocr_from(&ocr_path);
        assert_eq!(ocr_list.len(), 1);
        assert_eq!(ocr_list[0].text, "ocr recovered");

        let _ = fs::remove_dir_all(&dir);
    }
}
