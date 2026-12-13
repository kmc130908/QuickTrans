use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::core::PCWSTR;

const CF_UNICODETEXT: u32 = 13;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const MAX_BACKUP_BYTES_PER_FMT: usize = 32 * 1024 * 1024;

static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();
static SUPPRESS_UNTIL_MS: AtomicI64 = AtomicI64::new(0);
static FMT_EXCLUDE_MONITOR: OnceLock<u32> = OnceLock::new();
static FMT_CAN_INCLUDE_HISTORY: OnceLock<u32> = OnceLock::new();

fn mono_now_ms() -> i64 {
    let epoch = MONO_EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_millis() as i64
}

fn exclude_monitor_format() -> u32 {
    *FMT_EXCLUDE_MONITOR.get_or_init(|| {
        let name: Vec<u16> = "ExcludeClipboardContentFromMonitorProcessing\0"
            .encode_utf16()
            .collect();
        unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
    })
}

fn can_include_history_format() -> u32 {
    *FMT_CAN_INCLUDE_HISTORY.get_or_init(|| {
        let name: Vec<u16> = "CanIncludeInClipboardHistory\0".encode_utf16().collect();
        unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
    })
}

/// 在未来 ms 毫秒内抑制双击 Ctrl+C 监听（使用单调时钟，用于自身复制/取词还原/替换粘贴，§6.4）
pub fn suppress_for(ms: i64) {
    let target = mono_now_ms() + ms;
    SUPPRESS_UNTIL_MS.fetch_max(target, Ordering::SeqCst);
}

pub fn is_suppressed() -> bool {
    mono_now_ms() < SUPPRESS_UNTIL_MS.load(Ordering::Acquire)
}

pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// 多格式剪贴板快照（支持文本、文件列表、DIB、HTML/RTF 等 HGLOBAL 格式）
#[derive(Clone, Debug, Default)]
pub struct ClipboardBackup {
    pub formats: Vec<(u32, Vec<u8>)>,
    /// 存在无法按 HGLOBAL 安全备份的格式（如纯 GDI 位图句柄或超大对象）
    pub has_unbackupable: bool,
    pub open_failed: bool,
}

impl ClipboardBackup {
    pub fn is_safe_to_overwrite(&self) -> bool {
        !self.open_failed && !self.has_unbackupable
    }

    pub fn is_empty(&self) -> bool {
        self.formats.is_empty() && !self.has_unbackupable
    }
}

pub fn backup_clipboard() -> ClipboardBackup {
    let mut backup = ClipboardBackup::default();
    unsafe {
        if OpenClipboard(None).is_err() {
            backup.open_failed = true;
            return backup;
        }
        let has_dib = IsClipboardFormatAvailable(CF_DIB).is_ok()
            || IsClipboardFormatAvailable(CF_DIBV5).is_ok();
        let mut fmt = 0u32;
        for _ in 0..64 {
            fmt = EnumClipboardFormats(fmt);
            if fmt == 0 {
                break;
            }
            // GDI 句柄格式无法按 GlobalLock 拷贝；若有 DIB/DIBV5 可无损还原图片，否则标记为不可备份
            if matches!(fmt, CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE) {
                if !(fmt == CF_BITMAP && has_dib) {
                    backup.has_unbackupable = true;
                }
                continue;
            }
            let Ok(handle) = GetClipboardData(fmt) else {
                continue;
            };
            let hmem = HGLOBAL(handle.0);
            let sz = GlobalSize(hmem);
            if sz == 0 {
                continue;
            }
            if sz > MAX_BACKUP_BYTES_PER_FMT {
                backup.has_unbackupable = true;
                continue;
            }
            let ptr = GlobalLock(hmem) as *const u8;
            if ptr.is_null() {
                continue;
            }
            let data = std::slice::from_raw_parts(ptr, sz).to_vec();
            let _ = GlobalUnlock(hmem);
            backup.formats.push((fmt, data));
        }
        let _ = CloseClipboard();
    }
    backup
}

pub fn restore_clipboard(backup: &ClipboardBackup) -> bool {
    if backup.formats.is_empty() {
        return true;
    }
    for _ in 0..8 {
        unsafe {
            if OpenClipboard(None).is_err() {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            let ok = (|| -> bool {
                if EmptyClipboard().is_err() {
                    return false;
                }
                let mut wrote_any = false;
                for (fmt, bytes) in &backup.formats {
                    if write_clipboard_bytes(*fmt, bytes) {
                        wrote_any = true;
                    }
                }
                write_history_exclusion_markers();
                wrote_any
            })();
            let _ = CloseClipboard();
            if ok {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    false
}

/// 快速读剪贴板纯文本（先查 CF_UNICODETEXT 可用性避免无谓占锁，并按 GlobalSize 限界防越界读）
pub fn fast_clipboard_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hmem = HGLOBAL(handle.0);
            let max_u16 = (GlobalSize(hmem) / std::mem::size_of::<u16>()).min(2_000_000);
            if max_u16 == 0 {
                return None;
            }
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let raw_slice = std::slice::from_raw_parts(ptr, max_u16);
            let len = raw_slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
            let s = String::from_utf16_lossy(&raw_slice[..len]);
            let _ = GlobalUnlock(hmem);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

unsafe fn write_clipboard_bytes(fmt: u32, bytes: &[u8]) -> bool {
    let alloc_len = bytes.len().max(1);
    let Ok(hmem) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, alloc_len) }) else {
        return false;
    };
    let dst = unsafe { GlobalLock(hmem) as *mut u8 };
    if dst.is_null() {
        unsafe {
            let _ = GlobalFree(Some(hmem));
        }
        return false;
    }
    if !bytes.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
    } else {
        unsafe {
            *dst = 0;
        }
    }
    unsafe {
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(fmt, Some(HANDLE(hmem.0))).is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
    }
    true
}

unsafe fn write_history_exclusion_markers() {
    let zero_dword = 0u32.to_le_bytes();
    let fmt_mon = exclude_monitor_format();
    if fmt_mon != 0 {
        unsafe {
            let _ = write_clipboard_bytes(fmt_mon, &zero_dword);
        }
    }
    let fmt_hist = can_include_history_format();
    if fmt_hist != 0 {
        unsafe {
            let _ = write_clipboard_bytes(fmt_hist, &zero_dword);
        }
    }
}

/// 原生 Win32 重试写剪贴板（防回退 §6.19，避免占锁瞬间误报失败）
pub fn try_set_clipboard_text(text: &str) -> bool {
    try_set_clipboard_text_ex(text, false)
}

/// 原生 Win32 重试写剪贴板，可选排除 Windows Win+V 剪贴板历史（用于内部替换粘贴与临时写入）
pub fn try_set_clipboard_text_ex(text: &str, exclude_from_history: bool) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(
            wide.as_ptr() as *const u8,
            wide.len() * std::mem::size_of::<u16>(),
        )
    };

    for _ in 0..8 {
        unsafe {
            if OpenClipboard(None).is_err() {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            let ok = (|| -> bool {
                if EmptyClipboard().is_err() {
                    return false;
                }
                if !write_clipboard_bytes(CF_UNICODETEXT, bytes) {
                    return false;
                }
                if exclude_from_history {
                    write_history_exclusion_markers();
                }
                true
            })();
            let _ = CloseClipboard();
            if ok {
                return true;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    false
}
