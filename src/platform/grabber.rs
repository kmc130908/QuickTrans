use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_CONTROL, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, keybd_event,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindow, SetForegroundWindow,
};

use crate::platform::{clipboard, dnd};

const VK_C: u8 = 0x43;
const VK_V: u8 = 0x56;

const CONSOLE_CLASSES: &[&str] = &[
    "ConsoleWindowClass",
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "PseudoConsoleWindow",
    "mintty",
    "PuTTY",
];

#[derive(Copy, Clone, Debug)]
pub struct SelectionRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Debug)]
pub struct GrabResult {
    pub text: Option<String>,
    pub selection_rect: Option<SelectionRect>,
    pub source_hwnd: isize,
}

static GRAB_GEN: AtomicI32 = AtomicI32::new(0);
static GRAB_OP_BUSY: AtomicBool = AtomicBool::new(false);
static LAST_SEL_RECT: Mutex<Option<SelectionRect>> = Mutex::new(None);

/// 全局取词/回填互斥守卫：防止并发热键交错发送 `VK_CONTROL` + `VK_C`/`VK_V` 误删选区或互相覆盖剪贴板快照
pub struct GrabOpGuard;

impl Drop for GrabOpGuard {
    fn drop(&mut self) {
        GRAB_OP_BUSY.store(false, Ordering::Release);
    }
}

pub fn try_acquire_grab_op() -> Option<GrabOpGuard> {
    GRAB_OP_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| GrabOpGuard)
}

fn is_console_window(hwnd: HWND) -> bool {
    let cls = dnd::get_window_class(hwnd);
    CONSOLE_CLASSES
        .iter()
        .any(|c| c.eq_ignore_ascii_case(&cls))
}

struct SafeArrayGuard(*mut SAFEARRAY);

impl Drop for SafeArrayGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
}

fn try_uia_once(generation: i32) -> Option<(String, Option<SelectionRect>)> {
    unsafe {
        // 仅在 CoInitializeEx 成功（S_OK / S_FALSE）时才成对调用 CoUninitialize，避免 RPC_E_CHANGED_MODE 失衡
        let co_inited = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let res = (|| -> Option<(String, Option<SelectionRect>)> {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let focused = uia.GetFocusedElement().ok()?;

            // 密码框保护：绝不读取密码输入框内的文本
            if focused.CurrentIsPassword().is_ok_and(|b| b.as_bool()) {
                return None;
            }

            // 优先直接取 TextPattern，失败时沿 ControlViewWalker 向上回溯最多 4 层容器（适配 WPF TextBoxView / 浏览器嵌套节点）
            let mut pattern_opt: Option<IUIAutomationTextPattern> =
                focused.GetCurrentPatternAs(UIA_TextPatternId).ok();
            if pattern_opt.is_none()
                && let Ok(walker) = uia.ControlViewWalker()
            {
                let mut cur = focused;
                for _ in 0..4 {
                    let Ok(parent) = walker.GetParentElement(&cur) else {
                        break;
                    };
                    if parent.CurrentIsPassword().is_ok_and(|b| b.as_bool()) {
                        return None;
                    }
                    if let Ok(pat) = parent.GetCurrentPatternAs::<IUIAutomationTextPattern>(
                        UIA_TextPatternId,
                    ) {
                        pattern_opt = Some(pat);
                        break;
                    }
                    cur = parent;
                }
            }
            let pattern = pattern_opt?;

            let ranges = pattern.GetSelection().ok()?;
            let len = ranges.Length().ok()?;
            if len <= 0 {
                return None;
            }

            let mut full_text = String::new();
            let mut rect_out: Option<SelectionRect> = None;
            for idx in 0..len.min(64) {
                let Ok(range) = ranges.GetElement(idx) else {
                    continue;
                };
                if let Ok(bstr) = range.GetText(100_000) {
                    let piece = bstr.to_string();
                    if !piece.is_empty() {
                        if !full_text.is_empty() {
                            full_text.push('\n');
                        }
                        full_text.push_str(&piece);
                    }
                }
                if let Ok(rects_sa) = range.GetBoundingRectangles()
                    && !rects_sa.is_null()
                {
                    let _sa_guard = SafeArrayGuard(rects_sa);
                    let sa = &*rects_sa;
                    if sa.cDims == 1 {
                        let count = sa.rgsabound[0].cElements as usize;
                        if count >= 4 {
                            let mut data_ptr = std::ptr::null_mut();
                            if SafeArrayAccessData(rects_sa, &mut data_ptr).is_ok() {
                                if !data_ptr.is_null() {
                                    let vals = std::slice::from_raw_parts(
                                        data_ptr as *const f64,
                                        count,
                                    );
                                    for chunk in vals.as_chunks::<4>().0 {
                                        let (l, t, w, h) = (chunk[0], chunk[1], chunk[2], chunk[3]);
                                        if w > 0.0 && h > 0.0 {
                                            let r = SelectionRect {
                                                left: l.round() as i32,
                                                top: t.round() as i32,
                                                right: (l + w).round() as i32,
                                                bottom: (t + h).round() as i32,
                                            };
                                            rect_out = Some(match rect_out {
                                                None => r,
                                                Some(u) => SelectionRect {
                                                    left: u.left.min(r.left),
                                                    top: u.top.min(r.top),
                                                    right: u.right.max(r.right),
                                                    bottom: u.bottom.max(r.bottom),
                                                },
                                            });
                                        }
                                    }
                                }
                                let _ = SafeArrayUnaccessData(rects_sa);
                            }
                        }
                    }
                }
            }

            let trimmed = full_text.trim();
            if trimmed.is_empty() {
                return None;
            }

            if GRAB_GEN.load(Ordering::Acquire) == generation
                && let Ok(mut guard) = LAST_SEL_RECT.lock()
            {
                *guard = rect_out;
            }
            Some((trimmed.to_string(), rect_out))
        })();
        if co_inited {
            CoUninitialize();
        }
        res
    }
}

fn is_key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn any_interfering_down() -> bool {
    is_key_down(VK_MENU.0)
        || is_key_down(VK_LMENU.0)
        || is_key_down(VK_RMENU.0)
        || is_key_down(VK_SHIFT.0)
        || is_key_down(VK_LSHIFT.0)
        || is_key_down(VK_RSHIFT.0)
        || is_key_down(VK_LWIN.0)
        || is_key_down(VK_RWIN.0)
}

fn release_interfering_modifiers() {
    if !any_interfering_down() {
        return;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(180) && any_interfering_down() {
        thread::sleep(Duration::from_millis(10));
    }
    let keys = [
        VK_LMENU.0,
        VK_RMENU.0,
        VK_MENU.0,
        VK_LSHIFT.0,
        VK_RSHIFT.0,
        VK_SHIFT.0,
        VK_LWIN.0,
        VK_RWIN.0,
    ];
    unsafe {
        for vk in keys {
            if is_key_down(vk) {
                keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0);
            }
        }
    }
    thread::sleep(Duration::from_millis(10));
}

fn send_ctrl_key(vk: u8) {
    release_interfering_modifiers();
    unsafe {
        keybd_event(VK_CONTROL.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        thread::sleep(Duration::from_millis(8));
        keybd_event(vk, 0, KEYBD_EVENT_FLAGS(0), 0);
        thread::sleep(Duration::from_millis(8));
        keybd_event(vk, 0, KEYEVENTF_KEYUP, 0);
        thread::sleep(Duration::from_millis(8));
        keybd_event(VK_CONTROL.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn grab_via_clipboard(fg: HWND) -> Option<String> {
    if !fg.0.is_null() && is_console_window(fg) {
        return None;
    }

    let backup = clipboard::backup_clipboard();
    if !backup.is_safe_to_overwrite() {
        return None;
    }

    clipboard::suppress_for(900);
    let before = clipboard::clipboard_sequence_number();
    send_ctrl_key(VK_C);

    let start = Instant::now();
    let mut changed = false;
    while start.elapsed() < Duration::from_millis(250) {
        thread::sleep(Duration::from_millis(8));
        if clipboard::clipboard_sequence_number() != before {
            changed = true;
            break;
        }
    }

    if !changed {
        return None;
    }

    thread::sleep(Duration::from_millis(25));
    let grabbed = clipboard::fast_clipboard_text()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    // 无损还原原剪贴板（原剪贴板本就为空时同样显式清空，避免残留临时取词内容；并排除 Win+V 历史污染）
    clipboard::suppress_for(700);
    let _ = clipboard::restore_clipboard(&backup);

    grabbed
}

/// 读取当前选中文本（auto = UIA 800ms 超时 + 剪贴板降级，严格遵循 §6.8 / §6.19）。
/// 调用方通过 `try_acquire_grab_op()` 持锁后调用，彻底杜绝并发热键交错注入按键。
pub fn grab_selection_guarded(mode: &str, _guard: &GrabOpGuard) -> GrabResult {
    let fg = unsafe { GetForegroundWindow() };
    let generation = GRAB_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut g) = LAST_SEL_RECT.lock() {
        *g = None;
    }

    if !mode.eq_ignore_ascii_case("clipboard") {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(try_uia_once(generation));
        });
        if let Ok(Some((text, rect))) = rx.recv_timeout(Duration::from_millis(800)) {
            return GrabResult {
                text: Some(text),
                selection_rect: rect,
                source_hwnd: fg.0 as isize,
            };
        }
        if mode.eq_ignore_ascii_case("uia") {
            return GrabResult {
                text: None,
                selection_rect: None,
                source_hwnd: fg.0 as isize,
            };
        }
    }

    let text = grab_via_clipboard(fg);
    let sel_rect = LAST_SEL_RECT.lock().ok().and_then(|g| *g);
    GrabResult {
        text,
        selection_rect: sel_rect,
        source_hwnd: fg.0 as isize,
    }
}

/// 将译文直接粘贴替换来源窗口的当前选区（Alt+T 一键替换翻译）
pub fn replace_selection_in_window(target_hwnd: isize, replacement: &str) -> bool {
    if replacement.is_empty() {
        return false;
    }
    let Some(_op_guard) = try_acquire_grab_op() else {
        return false;
    };
    if target_hwnd != 0 {
        let hwnd = HWND(target_hwnd as *mut _);
        let valid = unsafe { IsWindow(Some(hwnd)).as_bool() };
        if !valid || is_console_window(hwnd) {
            return false;
        }
    }
    let backup = clipboard::backup_clipboard();
    if !backup.is_safe_to_overwrite() {
        return false;
    }
    clipboard::suppress_for(1200);
    if !clipboard::try_set_clipboard_text_ex(replacement, true) {
        return false;
    }

    if target_hwnd != 0 {
        unsafe {
            let _ = SetForegroundWindow(HWND(target_hwnd as *mut _));
        }
        thread::sleep(Duration::from_millis(40));
    }
    send_ctrl_key(VK_V);
    thread::sleep(Duration::from_millis(120));

    clipboard::suppress_for(700);
    let _ = clipboard::restore_clipboard(&backup);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grab_op_guard_blocks_concurrent_reentry_and_releases_on_drop() {
        let g1 = try_acquire_grab_op().expect("first grab op guard should succeed");
        assert!(
            try_acquire_grab_op().is_none(),
            "concurrent grab op must be rejected while first guard is held"
        );
        // 并发期间回填粘贴必须直接拒绝，不交错发 Ctrl+V
        assert!(!replace_selection_in_window(0, "hello"));
        drop(g1);
        let g2 = try_acquire_grab_op().expect("guard must be re-acquirable after drop");
        drop(g2);
    }
}
