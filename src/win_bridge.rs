use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Cursor;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_channel::Sender;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMNCRP_DISABLED, DWMNCRENDERINGPOLICY, DWMWA_BORDER_COLOR,
    DWMWA_CLOAKED, DWMWA_COLOR_NONE, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_NCRENDERING_POLICY,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, SetActiveWindow, SetFocus, UnregisterHotKey,
    VK_ESCAPE,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify,
    SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowExW, GA_ROOTOWNER,
    GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HHOOK, HICON, HTCLOSE, HTMINBUTTON,
    HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IMAGE_ICON,
    IsIconic, IsWindow, IsWindowVisible, KBDLLHOOKSTRUCT, KillTimer, LR_DEFAULTCOLOR,
    LR_LOADFROMFILE, LR_SHARED, LoadImageW, MA_ACTIVATE, MA_NOACTIVATE, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SIZE_RESTORED, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CLIPBOARDUPDATE, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_RBUTTONDOWN,
    WM_SETICON, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DLGFRAME, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::PCWSTR;

use crate::core::{i18n, logger};
use crate::platform::{clipboard, dnd, hotkey, toast};

/// 下载中心分类 Tab（与 `components::TAB_KINDS` 一一对应，仅展示 3 个模型页）
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ComponentTab {
    TextModel,
    OcrModel,
    VisionModel,
}

impl ComponentTab {
    pub fn index(self) -> usize {
        match self {
            Self::TextModel => 0,
            Self::OcrModel => 1,
            Self::VisionModel => 2,
        }
    }

    pub fn from_category(cat: &str) -> Option<Self> {
        match cat.trim().to_ascii_lowercase().as_str() {
            "model" | "text" | "text-model" | "engine" => Some(Self::TextModel),
            "ocr" | "ocr-model" | "ocr-engine" => Some(Self::OcrModel),
            "vision" | "vision-model" => Some(Self::VisionModel),
            _ => None,
        }
    }
}

/// 后台 Win32 桥接线程向 GPUI 主线程发送的事件
#[derive(Clone, Debug)]
pub enum NativeEvent {
    OpenSettings,
    OpenHistory,
    OpenComponents(Option<ComponentTab>),
    OpenWelcome,
    OpenManualInput,
    OpenTrayMenu { cursor_x: i32, cursor_y: i32 },
    TriggerTranslate { cursor_x: i32, cursor_y: i32 },
    TriggerDoubleCopy { text: String, source_hwnd: isize, cursor_x: i32, cursor_y: i32 },
    TriggerOcrTranslate,
    TriggerDelayedOcrTranslate { delay_secs: u64 },
    TriggerOcrCopy,
    TriggerReplace,
    TraySwitchTextModel(String),
    TraySwitchVisionModel(String),
    TraySwitchOcrModel(String),
    TraySwitchApiProfile(String),
    TrayCheckUpdate,
    TrayApplyUpdate,
    TrayAllowFullscreenApp(String, String),
    PopupPinChanged { hwnd: isize, pinned: bool },
    PopupSourceChanged { hwnd: isize, normalized_source: String },
    PopupSpeakStarted { hwnd: isize },
    CloseAllPopups,
    EscapePressed,
    QuitApp,
}

/// 托盘右键动态菜单与图标样式快照（P1-8）
#[derive(Clone, Debug, Default)]
pub struct TrayMenuSnapshot {
    pub tray_icon_style: i32,
    pub custom_tray_icon_path: String,
    pub hotkey_ocr: String,
    pub hotkey_ocr_copy: String,
    pub is_local_engine: bool,
    pub is_vision_mode: bool,
    pub vision_takeover: bool,
    pub text_models: Vec<(String, bool, bool)>,
    pub vision_models: Vec<(String, bool, bool)>,
    pub ocr_models: Vec<(String, bool, bool)>,
    pub api_profiles: Vec<(String, String, bool)>,
    pub version: String,
    pub has_pending_update: bool,
    pub open_popup_count: usize,
    pub last_fullscreen_blocked: Option<(String, String)>,
}

/// GPUI 主线程向 Win32 后台线程下发的控制指令（热重载 4 组热键与动态刷新托盘）
#[derive(Clone, Debug)]
pub enum BridgeCommand {
    ReloadHotkeys {
        translate: String,
        ocr: String,
        ocr_copy: String,
        replace: String,
        double_ctrl_c: bool,
    },
    /// 临时挂起全部全局热键（设置页录制热键期间避免软件自身抢占按键）
    SuspendHotkeys,
    RefreshTray(TrayMenuSnapshot),
}

#[derive(Copy, Clone, Debug, Default)]
pub struct MemoryStats {
    pub working_set_mb: f64,
    pub private_mb: f64,
}

#[derive(Copy, Clone, Debug)]
pub struct PopupPlacement {
    pub monitor_id: u64,
    pub logical_x: f32,
    pub logical_y: f32,
    pub logical_w: f32,
    pub logical_h: f32,
    pub phys_x: i32,
    pub phys_y: i32,
    pub phys_w: i32,
    pub phys_h: i32,
}

#[derive(Copy, Clone, Debug)]
pub struct TrayMenuPlacement {
    pub monitor_id: u64,
    pub logical_x: f32,
    pub logical_y: f32,
    pub logical_w: f32,
    pub logical_h: f32,
    pub phys_x: i32,
    pub phys_y: i32,
    pub phys_w: i32,
    pub phys_h: i32,
    pub submenu_on_left: bool,
    pub anchor_bottom: bool,
}

const HOTKEY_ID_TRANSLATE: i32 = 0x5154;
const HOTKEY_ID_OCR: i32 = 0x5155;
const HOTKEY_ID_OCR_COPY: i32 = 0x5156;
const HOTKEY_ID_REPLACE: i32 = 0x5157;
const ALL_HOTKEY_IDS: [i32; 4] = [
    HOTKEY_ID_TRANSLATE,
    HOTKEY_ID_OCR,
    HOTKEY_ID_OCR_COPY,
    HOTKEY_ID_REPLACE,
];
const WM_RELOAD_HOTKEYS: u32 = WM_APP + 10;
const WM_BRIDGE_QUIT: u32 = WM_APP + 11;
const WM_SET_ESC_HOOK: u32 = WM_APP + 12;
const WM_ACTIVATE_INSTANCE: u32 = WM_APP + 13;
const TIMER_ID_ESC_SWALLOW_EXPIRE: usize = 0x5154_0010;
const ESC_SWALLOW_TTL_MS: u64 = 800;
const SUBCLASS_ID_NOACTIVATE: usize = 0x5154_0001;
const SUBCLASS_ID_AUX_WINDOW: usize = 0x5154_0002;

static UNPINNED_POPUP_COUNT: AtomicUsize = AtomicUsize::new(0);
static DELAYED_OCR_ACTIVE: AtomicBool = AtomicBool::new(false);
/// `SWALLOW_NEXT_ESC_UP` 截止单调时间戳（毫秒；0 表示未激活；超过 800ms 自动失效，防丢 KEYUP 导致永久卡死）
static SWALLOW_ESC_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static POPUP_TOPMOST_YIELDED: AtomicBool = AtomicBool::new(false);
static AUX_OPENING_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();
static DOUBLE_CTRL_C_ENABLED: AtomicBool = AtomicBool::new(false);
static CLIPBOARD_LISTENER_ACTIVE: AtomicBool = AtomicBool::new(false);
static ESC_SENDER: OnceLock<Sender<NativeEvent>> = OnceLock::new();
static BRIDGE_EVENT_TX: OnceLock<Sender<NativeEvent>> = OnceLock::new();
static BRIDGE_MSG_HWND: AtomicIsize = AtomicIsize::new(0);
static BRIDGE_READY: AtomicBool = AtomicBool::new(false);
static BRIDGE_SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static BRIDGE_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
static ESC_HOOK_RAW: Mutex<isize> = Mutex::new(0);
static POPUP_HWNDS: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
static AUX_HWNDS: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
static ACTIVE_ICON_STATE: OnceLock<Mutex<(i32, String)>> = OnceLock::new();
static CACHED_FILE_HICONS: OnceLock<Mutex<(String, isize, isize)>> = OnceLock::new();
static SAVED_IME_HIMC: OnceLock<Mutex<HashMap<isize, isize>>> = OnceLock::new();
static DWM_DARK_CACHE: OnceLock<Mutex<HashMap<isize, bool>>> = OnceLock::new();
static PENDING_CMDS: OnceLock<Mutex<VecDeque<BridgeCommand>>> = OnceLock::new();
static DOUBLE_COPY_STATE: Mutex<Option<(String, Instant)>> = Mutex::new(None);

thread_local! {
    static BRIDGE_TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

fn pending_cmds() -> &'static Mutex<VecDeque<BridgeCommand>> {
    PENDING_CMDS.get_or_init(|| Mutex::new(VecDeque::new()))
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmAssociateContext(hwnd: HWND, himc: isize) -> isize;
}

fn monotonic_now_ms() -> u64 {
    MONOTONIC_EPOCH
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

fn popup_hwnds() -> &'static Mutex<HashSet<isize>> {
    POPUP_HWNDS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn aux_hwnds() -> &'static Mutex<HashSet<isize>> {
    AUX_HWNDS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn register_popup_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    if raw == 0 {
        return;
    }
    let mut set = popup_hwnds().lock().unwrap_or_else(|e| e.into_inner());
    set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
    set.insert(raw);
    drop(set);
    if !has_any_aux_window_open() && !in_aux_opening_grace() {
        POPUP_TOPMOST_YIELDED.store(false, Ordering::Release);
    }
}

pub fn unregister_popup_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    let empty = {
        let mut set = popup_hwnds().lock().unwrap_or_else(|e| e.into_inner());
        if raw != 0 {
            set.remove(&raw);
        }
        set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        set.is_empty()
    };
    if empty {
        POPUP_TOPMOST_YIELDED.store(false, Ordering::Release);
    }
}

pub fn is_popup_window_hwnd(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    let mut set = popup_hwnds().lock().unwrap_or_else(|e| e.into_inner());
    set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
    set.contains(&raw)
}

pub fn open_popup_count() -> usize {
    let mut set = popup_hwnds().lock().unwrap_or_else(|e| e.into_inner());
    set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
    set.len()
}

pub fn is_popup_topmost_yielded() -> bool {
    POPUP_TOPMOST_YIELDED.load(Ordering::Acquire)
}

pub fn clear_popup_topmost_yielded() {
    POPUP_TOPMOST_YIELDED.store(false, Ordering::Release);
}

pub fn in_aux_opening_grace() -> bool {
    monotonic_now_ms() < AUX_OPENING_UNTIL_MS.load(Ordering::Acquire)
}

pub fn clear_aux_opening_grace() {
    AUX_OPENING_UNTIL_MS.store(0, Ordering::Release);
}

/// 从浮窗或托盘打开自家辅助窗口（设置/历史/下载中心/欢迎页）前先取消全部浮窗置顶、
/// 放开 WS_EX_NOACTIVATE 并开启短暂保护期，避免浮窗抢占前景或 0 秒失焦误关（严格对齐老版 BeginOpeningAuxWindow）
pub fn begin_opening_aux_window(grace_ms: u64) {
    let until = monotonic_now_ms().saturating_add(grace_ms);
    AUX_OPENING_UNTIL_MS.store(until, Ordering::Release);
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    yield_popup_topmost(None);
}

/// 将所有打开的浮窗临时降级为普通非置顶并放开 WS_EX_NOACTIVATE，可选直接排在目标辅助窗之后，确保辅助窗一次置前
pub fn yield_popup_topmost(behind_aux: Option<HWND>) {
    let live: Vec<isize> = {
        let mut set = popup_hwnds().lock().unwrap_or_else(|e| e.into_inner());
        set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        set.iter().copied().collect()
    };
    if live.is_empty() {
        POPUP_TOPMOST_YIELDED.store(false, Ordering::Release);
        return;
    }
    POPUP_TOPMOST_YIELDED.store(true, Ordering::Release);
    for raw in live {
        let popup = HWND(raw as *mut _);
        set_window_ex_no_activate(popup, false);
        unsafe {
            let _ = SetWindowPos(
                popup,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            if let Some(aux) = behind_aux
                && aux != popup
                && IsWindow(Some(aux)).as_bool()
            {
                let _ = SetWindowPos(
                    popup,
                    Some(aux),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

/// 切回外部软件或关闭所有自家辅助窗口后，恢复指定浮窗置顶并按需恢复 WS_EX_NOACTIVATE
pub fn restore_popup_topmost_hwnd(popup: HWND, restore_no_activate: bool) {
    if popup.0.is_null() || unsafe { !IsWindow(Some(popup)).as_bool() } {
        return;
    }
    if restore_no_activate {
        set_window_ex_no_activate(popup, true);
    }
    unsafe {
        let _ = SetWindowPos(
            popup,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// 不抢占焦点的前提下将目标浮窗提升至最前（用于同文判重唤醒）
pub fn raise_popup_to_front(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let target_z = if is_popup_topmost_yielded() {
            HWND_TOP
        } else {
            HWND_TOPMOST
        };
        let _ = SetWindowPos(
            hwnd,
            Some(target_z),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

pub fn register_aux_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    if raw != 0 {
        aux_hwnds().lock().unwrap_or_else(|e| e.into_inner()).insert(raw);
        install_aux_window_subclass(hwnd);
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        yield_popup_topmost(Some(hwnd));
    }
}

pub fn unregister_aux_hwnd(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    if raw == 0 {
        return;
    }
    let empty = {
        let mut set = aux_hwnds().lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&raw);
        set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        set.is_empty()
    };
    if empty {
        clear_aux_opening_grace();
    }
}

pub fn has_any_aux_window_open() -> bool {
    let mut set = aux_hwnds().lock().unwrap_or_else(|e| e.into_inner());
    set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
    !set.is_empty()
}

pub fn is_aux_window_hwnd(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    let mut set = aux_hwnds().lock().unwrap_or_else(|e| e.into_inner());
    set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
    set.contains(&raw)
}

/// 判断当前前台窗口是否为 QuickTrans 自家的辅助窗口（含其弹出的子对话框/文件选择器，排除全部翻译浮窗）
pub fn is_quicktrans_aux_foreground(fg: isize) -> bool {
    if fg == 0 || is_popup_window_hwnd(fg) {
        return false;
    }
    if is_aux_window_hwnd(fg) {
        return true;
    }
    unsafe {
        let fg_hwnd = HWND(fg as *mut _);
        let fg_root = GetAncestor(fg_hwnd, GA_ROOTOWNER).0 as isize;
        if fg_root != 0 && is_popup_window_hwnd(fg_root) {
            return false;
        }
        if fg_root != 0 && is_aux_window_hwnd(fg_root) {
            return true;
        }
        let mut fg_pid = 0u32;
        GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid));
        fg_pid != 0 && fg_pid == std::process::id()
    }
}

/// 还原最小化并立即激活置前指定窗口（优先同步 Win32 置前，跨进程前景锁时短接线程输入队列）
pub fn bring_window_to_front(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if is_aux_window_hwnd(hwnd.0 as isize) {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            yield_popup_topmost(Some(hwnd));
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = BringWindowToTop(hwnd);
        if SetForegroundWindow(hwnd).as_bool() {
            let _ = SetActiveWindow(hwnd);
            return true;
        }

        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let attached = fg_tid != 0
            && fg_tid != cur_tid
            && AttachThreadInput(fg_tid, cur_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let ok = SetForegroundWindow(hwnd).as_bool();
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(fg_tid, cur_tid, false);
        }
        ok || GetForegroundWindow() == hwnd
    }
}

pub fn is_window_alive(raw: isize) -> bool {
    raw != 0 && unsafe { IsWindow(Some(HWND(raw as *mut _))).as_bool() }
}

/// 判断两个窗口是否属于同一进程或同一根属主（用于避免源应用弹出子菜单/对话框时误关浮窗）
pub fn is_same_window_family(a: isize, b: isize) -> bool {
    if a == 0 || b == 0 {
        return false;
    }
    if a == b {
        return true;
    }
    unsafe {
        let ha = HWND(a as *mut _);
        let hb = HWND(b as *mut _);
        if GetAncestor(ha, GA_ROOTOWNER) == GetAncestor(hb, GA_ROOTOWNER) {
            return true;
        }
        let mut pa = 0u32;
        let mut pb = 0u32;
        GetWindowThreadProcessId(ha, Some(&mut pa));
        GetWindowThreadProcessId(hb, Some(&mut pb));
        pa != 0 && pa == pb
    }
}

/// 纯几何计算：`cover` 矩形覆盖 `popup` 矩形的面积占比（0.0..=1.0），用于判断外部窗口是否完全遮住浮窗
pub fn rect_coverage_ratio(
    popup: (i32, i32, i32, i32),
    cover: (i32, i32, i32, i32),
) -> f64 {
    let pw = (popup.2 as i64) - (popup.0 as i64);
    let ph = (popup.3 as i64) - (popup.1 as i64);
    if pw <= 0 || ph <= 0 {
        return 0.0;
    }
    let ix1 = popup.0.max(cover.0) as i64;
    let iy1 = popup.1.max(cover.1) as i64;
    let ix2 = popup.2.min(cover.2) as i64;
    let iy2 = popup.3.min(cover.3) as i64;
    if ix2 <= ix1 || iy2 <= iy1 {
        return 0.0;
    }
    let inter_area = (ix2 - ix1) as f64 * (iy2 - iy1) as f64;
    let popup_area = pw as f64 * ph as f64;
    (inter_area / popup_area).clamp(0.0, 1.0)
}

fn get_visible_window_rect(hwnd: HWND) -> Option<RECT> {
    if hwnd.0.is_null() {
        return None;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return None;
        }
        // 过滤 DWM cloaked 的隐形 UWP / 虚拟桌面窗口，避免误触发浮窗遮挡自动关闭
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let mut rect = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if dwm_ok && rect.right > rect.left && rect.bottom > rect.top {
            return Some(rect);
        }
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            return Some(rect);
        }
        None
    }
}

/// 获取指定窗口真实可见左上角坐标（用于多浮窗位置微错开）
pub fn get_window_top_left(hwnd_raw: isize) -> Option<(i32, i32)> {
    if hwnd_raw == 0 {
        return None;
    }
    let rect = get_visible_window_rect(HWND(hwnd_raw as *mut _))?;
    Some((rect.left, rect.top))
}

/// 判断前台窗口 `fg_hwnd` 的可见区域是否覆盖了浮窗 `popup_hwnd` 至少 `threshold` 比例（如 0.95）
pub fn is_popup_covered_by_window(popup_hwnd: isize, fg_hwnd: isize, threshold: f64) -> bool {
    if popup_hwnd == 0 || fg_hwnd == 0 || popup_hwnd == fg_hwnd {
        return false;
    }
    let Some(pr) = get_visible_window_rect(HWND(popup_hwnd as *mut _)) else {
        return false;
    };
    let Some(fr) = get_visible_window_rect(HWND(fg_hwnd as *mut _)) else {
        return false;
    };
    let ratio = rect_coverage_ratio(
        (pr.left, pr.top, pr.right, pr.bottom),
        (fr.left, fr.top, fr.right, fr.bottom),
    );
    ratio >= threshold
}

fn arm_esc_swallow_at(now_ms: u64) {
    let until = now_ms.saturating_add(ESC_SWALLOW_TTL_MS).max(1);
    SWALLOW_ESC_UNTIL_MS.store(until, Ordering::Release);
}

fn clear_esc_swallow() {
    SWALLOW_ESC_UNTIL_MS.store(0, Ordering::Release);
}

fn is_esc_swallow_active_at(now_ms: u64) -> bool {
    let until = SWALLOW_ESC_UNTIL_MS.load(Ordering::Acquire);
    if until == 0 {
        return false;
    }
    if now_ms >= until {
        let _ = SWALLOW_ESC_UNTIL_MS.compare_exchange(
            until,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        return false;
    }
    true
}

fn consume_esc_swallow_at(now_ms: u64) -> bool {
    let until = SWALLOW_ESC_UNTIL_MS.swap(0, Ordering::AcqRel);
    until != 0 && now_ms < until
}

fn should_esc_hook_be_installed_at(now_ms: u64) -> bool {
    UNPINNED_POPUP_COUNT.load(Ordering::Acquire) > 0
        || DELAYED_OCR_ACTIVE.load(Ordering::Acquire)
        || is_esc_swallow_active_at(now_ms)
}

fn sync_esc_hook_state() {
    // 仅发唤醒信号，桥接线程在 WM_SET_ESC_HOOK 中直接读取最新原子状态决定挂/卸，避免多线程 wparam 乱序错位
    let raw = BRIDGE_MSG_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_SET_ESC_HOOK,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn cleanup_hwnd_caches(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    if let Some(ime_map) = SAVED_IME_HIMC.get() {
        ime_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hwnd_raw);
    }
    if let Some(dwm_map) = DWM_DARK_CACHE.get() {
        dwm_map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hwnd_raw);
    }
}

/// 同步当前打开的未钉住浮窗数量，按需挂接/卸载 WH_KEYBOARD_LL Esc 钩子（遵循 §6.5）
pub fn set_unpinned_popup_count(count: usize) {
    UNPINNED_POPUP_COUNT.store(count, Ordering::Release);
    sync_esc_hook_state();
}

pub fn set_delayed_ocr_active(active: bool) {
    DELAYED_OCR_ACTIVE.store(active, Ordering::Release);
    sync_esc_hook_state();
}

pub fn is_delayed_ocr_active() -> bool {
    DELAYED_OCR_ACTIVE.load(Ordering::Acquire)
}

pub fn get_process_memory() -> MemoryStats {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            pmc.cb,
        );
        if ok.is_ok() {
            MemoryStats {
                working_set_mb: pmc.WorkingSetSize as f64 / (1024.0 * 1024.0),
                private_mb: pmc.PrivateUsage as f64 / (1024.0 * 1024.0),
            }
        } else {
            MemoryStats::default()
        }
    }
}

/// 调用 `SetProcessWorkingSetSizeEx` 主动归还空闲工作集并记录回收前后内存
pub fn trim_working_set() {
    let before = get_process_memory();
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            windows::Win32::System::Memory::SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
    let after = get_process_memory();
    logger::log(format!(
        "Idle working set trimmed: {:.1} MB -> {:.1} MB (private {:.1} MB)",
        before.working_set_mb, after.working_set_mb, after.private_mb
    ));
}

/// 二次启动时向已运行的 GPUI 实例发送唤起消息（wparam=1 打开设置页，2 打开下载中心）
pub fn notify_existing_instance(open_components: bool) -> bool {
    let class_name: Vec<u16> = "QuickTransGpuiMsgSink\0".encode_utf16().collect();
    unsafe {
        let Ok(hwnd) = FindWindowExW(
            Some(HWND_MESSAGE),
            None,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
        ) else {
            return false;
        };
        if hwnd.0.is_null() {
            return false;
        }
        let code = if open_components { 2usize } else { 1usize };
        PostMessageW(Some(hwnd), WM_ACTIVATE_INSTANCE, WPARAM(code), LPARAM(0)).is_ok()
    }
}

pub fn get_cursor_pos() -> (i32, i32) {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            (pt.x, pt.y)
        } else {
            (400, 300)
        }
    }
}

pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

/// 纯几何计算：若新浮窗左上角与任一现有浮窗距离小于 `min_dist`，向右下顺移 `(step, step)` 错开（约束在屏幕工作区内）
#[allow(clippy::too_many_arguments)]
pub fn compute_staggered_origin(
    init_x: i32,
    init_y: i32,
    phys_w: i32,
    phys_h: i32,
    work_rect: (i32, i32, i32, i32),
    margin: i32,
    existing_top_lefts: &[(i32, i32)],
    min_dist: i32,
    step: i32,
) -> (i32, i32) {
    let (work_l, work_t, work_r, work_b) = work_rect;
    let min_x = work_l + margin;
    let min_y = work_t + margin;
    let max_x = (work_r - phys_w - margin).max(min_x);
    let max_y = (work_b - phys_h - margin).max(min_y);
    let mut x = init_x.clamp(min_x, max_x);
    let mut y = init_y.clamp(min_y, max_y);
    if existing_top_lefts.is_empty() || min_dist <= 0 || step <= 0 {
        return (x, y);
    }
    let min_dist_sq = (min_dist as i64) * (min_dist as i64);
    let collides = |cx: i32, cy: i32| {
        existing_top_lefts.iter().any(|&(ex, ey)| {
            let dx = (cx as i64) - (ex as i64);
            let dy = (cy as i64) - (ey as i64);
            dx * dx + dy * dy < min_dist_sq
        })
    };

    for _ in 0..8 {
        if !collides(x, y) {
            break;
        }
        let next_x = (x + step).clamp(min_x, max_x);
        let next_y = (y + step).clamp(min_y, max_y);
        if next_x == x && next_y == y {
            // 已贴到右下边界时，向左上回退错开，避免与现有浮窗完全叠合
            let back_x = (x - step).clamp(min_x, max_x);
            let back_y = (y - step).clamp(min_y, max_y);
            if back_x == x && back_y == y {
                break;
            }
            x = back_x;
            y = back_y;
            break;
        }
        x = next_x;
        y = next_y;
    }
    (x, y)
}

/// 按锚点（优先选中文字矩形，否则鼠标位置）所在显示器的真实 DPI 和工作区计算浮窗坐标，
/// 并针对现有浮窗左上角做微错开（距离 < 24px 时向右下顺移 (28, 28)，仍约束在工作区内）。
pub fn compute_popup_placement_staggered(
    anchor_x: i32,
    anchor_top: i32,
    anchor_bottom: i32,
    logical_w: f32,
    logical_h: f32,
    existing_top_lefts: &[(i32, i32)],
) -> PopupPlacement {
    unsafe {
        let pt = POINT {
            x: anchor_x,
            y: anchor_bottom,
        };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mon_l, mon_t, work_l, work_t, work_r, work_b) =
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                (
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                )
            } else {
                (0, 0, 0, 0, 1920, 1040)
            };

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;

        let margin = (14.0 * scale).round() as i32;
        let phys_w =
            ((logical_w * scale).round() as i32).min((work_r - work_l - margin * 2).max(380));
        let phys_h =
            ((logical_h * scale).round() as i32).min((work_b - work_t - margin * 2).max(260));

        let mut px_x = anchor_x - phys_w / 3;
        px_x = px_x.clamp(
            work_l + margin,
            (work_r - phys_w - margin).max(work_l + margin),
        );

        let offset_y = (14.0 * scale).round() as i32;
        let mut px_y = anchor_bottom + offset_y;
        if px_y + phys_h + margin > work_b {
            // 向上翻转时以选区顶边 anchor_top 为锚点，绝不遮挡选中原文
            px_y = anchor_top - phys_h - offset_y;
        }
        px_y = px_y.clamp(
            work_t + margin,
            (work_b - phys_h - margin).max(work_t + margin),
        );

        let min_dist = (24.0 * scale).round() as i32;
        let step = (28.0 * scale).round() as i32;
        let (px_x, px_y) = compute_staggered_origin(
            px_x,
            px_y,
            phys_w,
            phys_h,
            (work_l, work_t, work_r, work_b),
            margin,
            existing_top_lefts,
            min_dist,
            step,
        );

        PopupPlacement {
            monitor_id: hmon.0 as u64,
            logical_x: (px_x - mon_l) as f32 / scale,
            logical_y: (px_y - mon_t) as f32 / scale,
            logical_w: phys_w as f32 / scale,
            logical_h: phys_h as f32 / scale,
            phys_x: px_x,
            phys_y: px_y,
            phys_w,
            phys_h,
        }
    }
}

/// 计算 GPUI 托盘右键自绘菜单的多屏/高 DPI 精确位置：自动检测鼠标所在屏幕工作区并避让任务栏与边缘，
/// 同时决定二级子菜单向左还是向右展开（默认托盘位于右下角时向左展开，绝不裁切）。
pub fn compute_tray_menu_placement(
    cursor_x: i32,
    cursor_y: i32,
    main_w: f32,
    main_h: f32,
    sub_w: f32,
    sub_gap: f32,
    shadow_pad: f32,
) -> TrayMenuPlacement {
    unsafe {
        let pt = POINT {
            x: cursor_x,
            y: cursor_y,
        };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);

        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mon_l, mon_t, work_l, work_t, work_r, work_b) =
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                (
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                )
            } else {
                (0, 0, 0, 0, 1920, 1040)
            };

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;

        let margin = (8.0 * scale).round() as i32;
        let pad = (shadow_pad * scale).round() as i32;
        let main_pw = (main_w * scale).round() as i32;
        let sub_pw = (sub_w * scale).round() as i32;
        let gap_p = (sub_gap * scale).round() as i32;
        let work_w = (work_r - work_l).max(main_pw + pad * 2);
        let work_h = (work_b - work_t).max(260);

        let phys_w =
            (main_pw + gap_p + sub_pw + pad * 2 + (4.0 * scale).round() as i32).min(work_w);
        let phys_h = ((main_h * scale).round() as i32 + pad * 2).min(work_h);

        let anchor_bottom = cursor_y >= work_t + work_h / 2;
        let phys_y = if anchor_bottom {
            let target_card_b = (cursor_y - (4.0 * scale).round() as i32).min(work_b - margin);
            let win_b = (target_card_b + pad).min(work_b);
            (win_b - phys_h).max(work_t)
        } else {
            let target_card_t = (cursor_y + (4.0 * scale).round() as i32).max(work_t + margin);
            (target_card_t - pad).clamp(work_t, (work_b - phys_h).max(work_t))
        };

        // 如果鼠标右侧放得下主菜单 + 子菜单，则主菜单靠左、子菜单向右展开；否则主菜单贴近鼠标右侧、子菜单向左展开
        let can_expand_right = cursor_x + main_pw + gap_p + sub_pw + margin <= work_r;
        let (submenu_on_left, phys_x) = if can_expand_right {
            let main_l = cursor_x.max(work_l + margin);
            let x = (main_l - pad).clamp(work_l, (work_r - phys_w).max(work_l));
            (false, x)
        } else {
            let main_r = cursor_x.min(work_r - margin);
            let x = (main_r + pad - phys_w).clamp(work_l, (work_r - phys_w).max(work_l));
            (true, x)
        };

        TrayMenuPlacement {
            monitor_id: hmon.0 as u64,
            logical_x: (phys_x - mon_l) as f32 / scale,
            logical_y: (phys_y - mon_t) as f32 / scale,
            logical_w: phys_w as f32 / scale,
            logical_h: phys_h as f32 / scale,
            phys_x,
            phys_y,
            phys_w,
            phys_h,
            submenu_on_left,
            anchor_bottom,
        }
    }
}

/// 将 GPUI 托盘菜单设为无任务栏图标（WS_EX_TOOLWINDOW）、去除外框 DWM 轮廓、置顶定位并主动置前获取焦点。
pub fn apply_tray_menu_window_rect(hwnd: HWND, placement: TrayMenuPlacement) {
    unsafe {
        // 剥离非客户区标题栏与边框样式，强制纯 WS_POPUP，消除顶部 1px 白线与 DWM 矩形外框
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let strip_mask = (WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_BORDER.0
            | WS_DLGFRAME.0
            | WS_SYSMENU.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0) as isize;
        let add_mask = (WS_POPUP.0 | WS_CLIPSIBLINGS.0 | WS_CLIPCHILDREN.0) as isize;
        let new_style = (style & !strip_mask) | add_mask;
        if new_style != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
        }

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_ex = (ex | (WS_EX_TOOLWINDOW.0 as isize)) & !(WS_EX_NOACTIVATE.0 as isize);
        if new_ex != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
        }

        // 禁用外层透明大窗口的 DWM 非客户区渲染、圆角与边框，仅保留 GPUI 内部菜单卡片自身圆角与阴影
        let nc_disabled: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            &nc_disabled as *const _ as *const _,
            size_of::<DWMNCRENDERINGPOLICY>() as u32,
        );
        let no_round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &no_round as *const _ as *const _,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let no_border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const _,
            size_of::<u32>() as u32,
        );

        let is_aligned = |cur: &RECT| {
            (cur.left - placement.phys_x).abs() <= 1
                && (cur.top - placement.phys_y).abs() <= 1
                && ((cur.right - cur.left) - placement.phys_w).abs() <= 1
                && ((cur.bottom - cur.top) - placement.phys_h).abs() <= 1
        };

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            placement.phys_x,
            placement.phys_y,
            placement.phys_w,
            placement.phys_h,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let mut cur = RECT::default();
        if GetWindowRect(hwnd, &mut cur).is_ok() && !is_aligned(&cur) {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                placement.phys_x,
                placement.phys_y,
                placement.phys_w,
                placement.phys_h,
                SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(1) as usize;
            let ch = (client.bottom - client.top).max(1) as usize;
            let _ = SendMessageW(
                hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(LPARAM(((ch & 0xFFFF) << 16 | (cw & 0xFFFF)) as isize)),
            );
        }
        let _ = bring_window_to_front(hwnd);
    }
}

/// 将浮窗精确摆放到物理像素坐标并保持 HWND_TOPMOST（兼容多屏混合 DPI 与负坐标副屏），
/// 同时按真实客户端尺寸同步 `WM_SIZE`，确保 GPUI 平台窗口尺寸与 D3D11 SwapChain 立即对齐。
pub fn apply_popup_window_rect(hwnd: HWND, placement: PopupPlacement, show_no_activate: bool) {
    unsafe {
        let is_aligned = |cur: &RECT| {
            (cur.left - placement.phys_x).abs() <= 1
                && (cur.top - placement.phys_y).abs() <= 1
                && ((cur.right - cur.left) - placement.phys_w).abs() <= 1
                && ((cur.bottom - cur.top) - placement.phys_h).abs() <= 1
        };

        let target_z = if is_popup_topmost_yielded() {
            HWND_NOTOPMOST
        } else {
            HWND_TOPMOST
        };
        let mut cur = RECT::default();
        if GetWindowRect(hwnd, &mut cur).is_err() || !is_aligned(&cur) {
            let _ = SetWindowPos(
                hwnd,
                Some(target_z),
                placement.phys_x,
                placement.phys_y,
                placement.phys_w,
                placement.phys_h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            // 跨不同 DPI 屏幕移动时 WM_DPICHANGED 可能用系统建议矩形覆盖一次，二次对齐锁定精确目标尺寸
            if GetWindowRect(hwnd, &mut cur).is_ok() && !is_aligned(&cur) {
                let _ = SetWindowPos(
                    hwnd,
                    Some(target_z),
                    placement.phys_x,
                    placement.phys_y,
                    placement.phys_w,
                    placement.phys_h,
                    SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
        if show_no_activate {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

        // 按真实客户端像素尺寸显式派发一次 WM_SIZE，保证 platform_window.content_size() 与 SwapChain 像素级同步
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(1) as u32;
            let ch = (client.bottom - client.top).max(1) as u32;
            let lparam = (((ch & 0xFFFF) << 16) | (cw & 0xFFFF)) as isize;
            let _ = SendMessageW(
                hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(LPARAM(lparam)),
            );
        }
    }
}

/// 按逻辑高度增量动态调整已有翻译浮窗高度（供纯译文模式临时展开/收起原文框使用），保持当前屏幕工作区约束与置顶态
pub fn adjust_popup_height(hwnd: HWND, delta_logical_h: f32) {
    if hwnd.0.is_null() || delta_logical_h.abs() < 1.0 {
        return;
    }
    unsafe {
        let mut cur = RECT::default();
        if GetWindowRect(hwnd, &mut cur).is_err() {
            return;
        }
        let hmon = MonitorFromPoint(
            POINT {
                x: (cur.left + cur.right) / 2,
                y: (cur.top + cur.bottom) / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (work_t, work_b) = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            (mi.rcWork.top, mi.rcWork.bottom)
        } else {
            (0, 1040)
        };
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;
        let margin = (14.0 * scale).round() as i32;
        let cur_w = cur.right - cur.left;
        let cur_h = cur.bottom - cur.top;
        let min_h = (260.0 * scale).round() as i32;
        let max_h = (work_b - work_t - margin * 2).max(min_h);
        let new_h = (cur_h + (delta_logical_h * scale).round() as i32).clamp(min_h, max_h);
        let new_y = cur
            .top
            .clamp(work_t + margin, (work_b - new_h - margin).max(work_t + margin));

        let _ = SetWindowPos(
            hwnd,
            None,
            cur.left,
            new_y,
            cur_w,
            new_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(1) as u32;
            let ch = (client.bottom - client.top).max(1) as u32;
            let lparam = (((ch & 0xFFFF) << 16) | (cw & 0xFFFF)) as isize;
            let _ = SendMessageW(
                hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(LPARAM(lparam)),
            );
        }
    }
}

/// 在设置窗口旁计算样板预览浮窗的逻辑/物理坐标（优先右侧，放不下时自动放左侧或屏幕内居中）
pub fn compute_preview_popup_placement(
    settings_hwnd: Option<HWND>,
    logical_w: f32,
    logical_h: f32,
) -> PopupPlacement {
    unsafe {
        let mut s_rect = RECT::default();
        let has_settings = settings_hwnd.is_some_and(|h| GetWindowRect(h, &mut s_rect).is_ok());
        let ref_pt = if has_settings {
            POINT {
                x: (s_rect.left + s_rect.right) / 2,
                y: (s_rect.top + s_rect.bottom) / 2,
            }
        } else {
            let (x, y) = get_cursor_pos();
            POINT { x, y }
        };
        let hmon = MonitorFromPoint(ref_pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mon_l, mon_t, work_l, work_t, work_r, work_b) =
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                (
                    mi.rcMonitor.left,
                    mi.rcMonitor.top,
                    mi.rcWork.left,
                    mi.rcWork.top,
                    mi.rcWork.right,
                    mi.rcWork.bottom,
                )
            } else {
                (0, 0, 0, 0, 1920, 1040)
            };

        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;

        let margin = (14.0 * scale).round() as i32;
        let gap = (12.0 * scale).round() as i32;
        let phys_w = ((logical_w * scale).round() as i32)
            .min((work_r - work_l - margin * 2).max(380));
        let phys_h = ((logical_h * scale).round() as i32)
            .min((work_b - work_t - margin * 2).max(280));

        let (mut px_x, mut px_y) = if has_settings {
            let try_right = s_rect.right + gap;
            let try_left = s_rect.left - gap - phys_w;
            let x = if try_right + phys_w + margin <= work_r {
                try_right
            } else if try_left >= work_l + margin {
                try_left
            } else {
                work_r - phys_w - margin
            };
            (x, s_rect.top + (24.0 * scale).round() as i32)
        } else {
            (
                work_l + (work_r - work_l - phys_w) / 2,
                work_t + (work_b - work_t - phys_h) / 2,
            )
        };
        px_x = px_x.clamp(work_l + margin, (work_r - phys_w - margin).max(work_l + margin));
        px_y = px_y.clamp(work_t + margin, (work_b - phys_h - margin).max(work_t + margin));

        PopupPlacement {
            monitor_id: hmon.0 as u64,
            logical_x: (px_x - mon_l) as f32 / scale,
            logical_y: (px_y - mon_t) as f32 / scale,
            logical_w: phys_w as f32 / scale,
            logical_h: phys_h as f32 / scale,
            phys_x: px_x,
            phys_y: px_y,
            phys_w,
            phys_h,
        }
    }
}

/// 动态调整预览样板浮窗的物理宽高（保持当前位置与非置顶态），并同步 WM_SIZE
pub fn resize_preview_popup_window(hwnd: HWND, logical_w: f32, logical_h: f32) {
    unsafe {
        let mut cur = RECT::default();
        if GetWindowRect(hwnd, &mut cur).is_err() {
            return;
        }
        let hmon = MonitorFromPoint(
            POINT {
                x: (cur.left + cur.right) / 2,
                y: (cur.top + cur.bottom) / 2,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (work_l, work_t, work_r, work_b) = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            (
                mi.rcWork.left,
                mi.rcWork.top,
                mi.rcWork.right,
                mi.rcWork.bottom,
            )
        } else {
            (0, 0, 1920, 1040)
        };
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;
        let margin = (14.0 * scale).round() as i32;
        let phys_w = ((logical_w * scale).round() as i32)
            .min((work_r - work_l - margin * 2).max(380));
        let phys_h = ((logical_h * scale).round() as i32)
            .min((work_b - work_t - margin * 2).max(280));
        let x = cur
            .left
            .clamp(work_l + margin, (work_r - phys_w - margin).max(work_l + margin));
        let y = cur
            .top
            .clamp(work_t + margin, (work_b - phys_h - margin).max(work_t + margin));

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            x,
            y,
            phys_w,
            phys_h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_ok() {
            let cw = (client.right - client.left).max(1) as u32;
            let ch = (client.bottom - client.top).max(1) as u32;
            let lparam = (((ch & 0xFFFF) << 16) | (cw & 0xFFFF)) as isize;
            let _ = SendMessageW(
                hwnd,
                WM_SIZE,
                Some(WPARAM(SIZE_RESTORED as usize)),
                Some(LPARAM(lparam)),
            );
        }
    }
}

fn active_icon_state() -> &'static Mutex<(i32, String)> {
    ACTIVE_ICON_STATE.get_or_init(|| Mutex::new((1, String::new())))
}

fn cached_file_hicons() -> &'static Mutex<(String, isize, isize)> {
    CACHED_FILE_HICONS.get_or_init(|| Mutex::new((String::new(), 0, 0)))
}

pub fn builtin_tray_icon_bytes(style: i32) -> &'static [u8] {
    match style {
        2 => include_bytes!("../assets/tray2.ico"),
        3 => include_bytes!("../assets/tray3.ico"),
        4 => include_bytes!("../assets/tray4.ico"),
        _ => include_bytes!("../assets/tray1.ico"),
    }
}

/// 将任意常见图片（PNG/JPG/ICO/WEBP/BMP/GIF）居中裁切为正方形，并生成包含 16/24/32/48/256px 多分辨率的标准 .ico 文件
pub fn import_custom_icon_to_ico(src_path: &Path, dst_ico_path: &Path) -> Result<(), String> {
    let img = image::open(src_path).map_err(|e| format!("无法读取图片文件：{e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("图片尺寸无效".into());
    }
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    let square = img.crop_imm(x, y, side, side);

    const SIZES: [u32; 5] = [16, 24, 32, 48, 256];
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());
    for sz in SIZES {
        let resized = square
            .resize_exact(sz, sz, image::imageops::FilterType::Lanczos3)
            .into_rgba8();
        let mut png_bytes = Vec::new();
        let mut cursor = Cursor::new(&mut png_bytes);
        image::DynamicImage::ImageRgba8(resized)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| format!("编码 {sz}px PNG 帧失败：{e}"))?;
        frames.push((sz, png_bytes));
    }

    // 组装标准 Windows ICO 容器（ICONDIR + ICONDIRENTRY[] + PNG 帧数据）
    let count = frames.len() as u16;
    let header_len = 6usize + 16usize * frames.len();
    let total_len: usize = header_len + frames.iter().map(|(_, b)| b.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_len as u32;
    for (sz, bytes) in &frames {
        let dim_byte = if *sz >= 256 { 0u8 } else { *sz as u8 };
        out.push(dim_byte);
        out.push(dim_byte);
        out.push(0); // color palette
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += bytes.len() as u32;
    }
    for (_, bytes) in &frames {
        out.extend_from_slice(bytes);
    }

    if let Some(parent) = dst_ico_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = dst_ico_path.with_extension("ico.tmp");
    fs::write(&tmp, &out).map_err(|e| format!("写入临时图标文件失败：{e}"))?;
    if dst_ico_path.exists() {
        let _ = fs::remove_file(dst_ico_path);
    }
    fs::rename(&tmp, dst_ico_path).map_err(|e| format!("保存自定义图标失败：{e}"))?;
    Ok(())
}

/// 更新桌面/开始菜单中已存在的 QuickTrans.lnk 快捷方式图标并通知资源管理器刷新
pub fn update_shortcut_icons_async(custom_ico: Option<PathBuf>) {
    std::thread::spawn(move || {
        let icon_target = match custom_ico {
            Some(p) if p.is_file() => format!("{},0", p.display()),
            _ => match std::env::current_exe() {
                Ok(exe) => format!("{},0", exe.display()),
                Err(_) => return,
            },
        };
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(profile) = std::env::var("USERPROFILE") {
            candidates.push(PathBuf::from(&profile).join("Desktop").join("QuickTrans.lnk"));
        }
        if let Ok(pub_dir) = std::env::var("PUBLIC") {
            candidates.push(PathBuf::from(&pub_dir).join("Desktop").join("QuickTrans.lnk"));
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            let programs = PathBuf::from(&appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs");
            candidates.push(programs.join("QuickTrans.lnk"));
            candidates.push(programs.join("QuickTrans").join("QuickTrans.lnk"));
        }
        let existing: Vec<PathBuf> = candidates.into_iter().filter(|p| p.is_file()).collect();
        if existing.is_empty() {
            return;
        }
        let escaped_icon = icon_target.replace('\'', "''");
        let mut script = String::from("$ws = New-Object -ComObject WScript.Shell;");
        for lnk in &existing {
            let p = lnk.display().to_string().replace('\'', "''");
            script.push_str(&format!(
                "try {{ $s = $ws.CreateShortcut('{p}'); $s.IconLocation = '{escaped_icon}'; $s.Save() }} catch {{}};"
            ));
        }
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(0x0800_0000)
            .output();
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
    });
}

/// 更新全局激活图标配置，并立即刷新所有已打开窗口的标题栏/任务栏图标
pub fn set_active_app_icon(style: i32, custom_path: &str) {
    {
        let mut st = active_icon_state().lock().unwrap_or_else(|e| e.into_inner());
        *st = (style.clamp(1, 5), custom_path.trim().to_string());
    }
    let hwnds: Vec<isize> = {
        let mut set = aux_hwnds().lock().unwrap_or_else(|e| e.into_inner());
        set.retain(|&h| unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() });
        set.iter().copied().collect()
    };
    for raw in hwnds {
        apply_window_icons(HWND(raw as *mut _));
    }
}

fn load_cached_file_hicons(ico_path: &Path) -> Option<(isize, isize)> {
    let mtime = fs::metadata(ico_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let key = format!("{}#{mtime}", ico_path.display());
    let mut cache = cached_file_hicons()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.0 == key && cache.1 != 0 && cache.2 != 0 {
        return Some((cache.1, cache.2));
    }
    let wide: Vec<u16> = ico_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let flags = LR_LOADFROMFILE | LR_DEFAULTCOLOR;
    let big = unsafe {
        LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, 48, 48, flags)
            .ok()
            .map(|h| h.0 as isize)
    }?;
    let small = unsafe {
        LoadImageW(None, PCWSTR(wide.as_ptr()), IMAGE_ICON, 16, 16, flags)
            .ok()
            .map(|h| h.0 as isize)
    }?;
    if cache.1 != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(cache.1 as *mut _));
        }
    }
    if cache.2 != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(cache.2 as *mut _));
        }
    }
    *cache = (key, big, small);
    Some((big, small))
}

fn resolve_active_ico_file(style: i32, custom_path: &str) -> Option<PathBuf> {
    if style == 5 && !custom_path.is_empty() {
        let p = PathBuf::from(custom_path);
        if p.is_file() {
            return Some(p);
        }
    }
    if (2..=4).contains(&style) {
        let tmp = std::env::temp_dir().join(format!("quicktrans-builtin-tray{style}.ico"));
        if !tmp.is_file() {
            let _ = fs::write(&tmp, builtin_tray_icon_bytes(style));
        }
        if tmp.is_file() {
            return Some(tmp);
        }
    }
    None
}

/// 为窗口设置 48px 大图标（任务栏）与 16px 小图标（标题栏），自动适配内置样式与自定义图标
pub fn apply_window_icons(hwnd: HWND) {
    let (style, custom_path) = active_icon_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(ico_file) = resolve_active_ico_file(style, &custom_path)
        && let Some((big, small)) = load_cached_file_hicons(&ico_file)
    {
        unsafe {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big)),
            );
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small)),
            );
        }
        return;
    }
    unsafe {
        let Ok(hmod) = GetModuleHandleW(None) else {
            return;
        };
        #[allow(clippy::manual_dangling_ptr)]
        let res_id = PCWSTR(1usize as *const u16);
        let flags = LR_DEFAULTCOLOR | LR_SHARED;
        if let Ok(big) = LoadImageW(Some(hmod.into()), res_id, IMAGE_ICON, 48, 48, flags) {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big.0 as isize)),
            );
        }
        if let Ok(small) = LoadImageW(Some(hmod.into()), res_id, IMAGE_ICON, 16, 16, flags) {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small.0 as isize)),
            );
        }
    }
}

pub fn extract_hwnd(window: &gpui_kit::Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(HWND(win32.hwnd.get() as *mut _)),
        _ => None,
    }
}

unsafe extern "system" fn aux_window_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _ref_data: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            let hit_test = (lparam.0 as usize & 0xFFFF) as u32;
            let mouse_msg = ((lparam.0 as usize >> 16) & 0xFFFF) as u32;
            if mouse_msg != 0 {
                clear_aux_opening_grace();
                yield_popup_topmost(Some(hwnd));
                if hit_test != HTCLOSE && hit_test != HTMINBUTTON {
                    unsafe {
                        if GetForegroundWindow() != hwnd {
                            if IsIconic(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            }
                            let _ = SetWindowPos(
                                hwnd,
                                Some(HWND_TOP),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE,
                            );
                            let _ = BringWindowToTop(hwnd);
                            let _ = SetForegroundWindow(hwnd);
                            let _ = SetActiveWindow(hwnd);
                        }
                    }
                }
                return LRESULT(MA_ACTIVATE as isize);
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => unsafe {
            if GetForegroundWindow() != hwnd {
                clear_aux_opening_grace();
                yield_popup_topmost(Some(hwnd));
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE,
                );
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetActiveWindow(hwnd);
            }
        },
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) != 0 {
                clear_aux_opening_grace();
                yield_popup_topmost(Some(hwnd));
            }
        }
        WM_NCDESTROY => {
            unregister_aux_hwnd(hwnd);
            cleanup_hwnd_caches(hwnd.0 as isize);
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(aux_window_subclass_proc), uid_subclass);
            }
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

pub fn install_aux_window_subclass(hwnd: HWND) {
    unsafe {
        let _ = SetWindowSubclass(
            hwnd,
            Some(aux_window_subclass_proc),
            SUBCLASS_ID_AUX_WINDOW,
            0,
        );
    }
}

unsafe extern "system" fn no_activate_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _ref_data: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            if (ex & (WS_EX_NOACTIVATE.0 as isize)) != 0 {
                return LRESULT(MA_NOACTIVATE as isize);
            }
            // 降级非置顶或编辑态下，单击客户区任意位置一次即激活并置前，同时放行本次鼠标点击
            let mouse_msg = ((lparam.0 as usize >> 16) & 0xFFFF) as u32;
            if mouse_msg != 0 {
                unsafe {
                    if GetForegroundWindow() != hwnd {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE,
                        );
                        let _ = BringWindowToTop(hwnd);
                        let _ = SetForegroundWindow(hwnd);
                        let _ = SetActiveWindow(hwnd);
                    }
                }
                return LRESULT(MA_ACTIVATE as isize);
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            if (ex & (WS_EX_NOACTIVATE.0 as isize)) == 0 {
                unsafe {
                    if GetForegroundWindow() != hwnd {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOP),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE,
                        );
                        let _ = BringWindowToTop(hwnd);
                        let _ = SetForegroundWindow(hwnd);
                        let _ = SetActiveWindow(hwnd);
                    }
                }
            }
        }
        WM_NCDESTROY => {
            unregister_popup_hwnd(hwnd);
            cleanup_hwnd_caches(hwnd.0 as isize);
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(no_activate_subclass_proc), uid_subclass);
            }
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

pub fn install_no_activate_subclass(hwnd: HWND) {
    unsafe {
        let _ = SetWindowSubclass(
            hwnd,
            Some(no_activate_subclass_proc),
            SUBCLASS_ID_NOACTIVATE,
            0,
        );
    }
}

/// 仅切换浮窗 WS_EX_NOACTIVATE（保留 WS_EX_TOOLWINDOW），不篡改 Z 序/置顶状态
pub fn set_window_ex_no_activate(hwnd: HWND, no_activate: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let with_tool = ex | (WS_EX_TOOLWINDOW.0 as isize);
        let new_ex = if no_activate {
            with_tool | (WS_EX_NOACTIVATE.0 as isize)
        } else {
            with_tool & !(WS_EX_NOACTIVATE.0 as isize)
        };
        if new_ex != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// 非输入态分离 IME，防止无焦点模式下输入法劫持按键；切回可编辑态恢复原 HIMC
pub fn set_window_ime_enabled(hwnd: HWND, enabled: bool) {
    unsafe {
        let ime_map = SAVED_IME_HIMC.get_or_init(|| Mutex::new(HashMap::new()));
        let key = hwnd.0 as isize;
        let mut map = ime_map.lock().unwrap_or_else(|e| e.into_inner());
        if !enabled {
            map.entry(key).or_insert_with(|| ImmAssociateContext(hwnd, 0));
        } else if let Some(prev) = map.remove(&key)
            && prev != 0
        {
            let _ = ImmAssociateContext(hwnd, prev);
        }
    }
}

/// 为浮窗设置 WS_EX_TOOLWINDOW、按需切换 WS_EX_NOACTIVATE 与 IME 隔离，未处于退让态时确保 HWND_TOPMOST
pub fn set_window_no_activate(hwnd: HWND, no_activate: bool) {
    set_window_ex_no_activate(hwnd, no_activate);
    set_window_ime_enabled(hwnd, !no_activate);
    if !is_popup_topmost_yielded() {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

pub fn apply_win11_dwm(hwnd: HWND, dark: bool) {
    let key = hwnd.0 as isize;
    if key == 0 {
        return;
    }
    let cache = DWM_DARK_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&key).copied() == Some(dark) {
            return;
        }
        // 防止缓存无限增长：保留活跃窗口条目
        if map.len() > 64 {
            map.clear();
        }
        map.insert(key, dark);
    }

    unsafe {
        let round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let dark_val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN || msg == WM_KEYUP || msg == WM_SYSKEYUP {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if kb.vkCode == VK_ESCAPE.0 as u32 {
                let now_ms = monotonic_now_ms();
                if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                    if consume_esc_swallow_at(now_ms) {
                        sync_esc_hook_state();
                        return LRESULT(1);
                    }
                    if !should_esc_hook_be_installed_at(now_ms) {
                        sync_esc_hook_state();
                    }
                } else {
                    let has_unpinned = UNPINNED_POPUP_COUNT.load(Ordering::Acquire) > 0;
                    let delayed_ocr = DELAYED_OCR_ACTIVE.load(Ordering::Acquire);
                    if has_unpinned || delayed_ocr {
                        let fg = unsafe { GetForegroundWindow().0 as isize };
                        // 遵循 §6.5：设置页/历史窗/下载中心/欢迎页在前台时，不吞 Esc 也不关浮窗
                        if delayed_ocr || !is_quicktrans_aux_foreground(fg) {
                            arm_esc_swallow_at(now_ms);
                            if let Some(tx) = ESC_SENDER.get() {
                                let _ = tx.try_send(NativeEvent::EscapePressed);
                            }
                            sync_esc_hook_state();
                            return LRESULT(1);
                        }
                    } else if is_esc_swallow_active_at(now_ms) {
                        // 长按 Esc 尚未松手时的连发 KEYDOWN 一并吞掉（800ms 内有效），防止穿透到前台窗口
                        return LRESULT(1);
                    } else {
                        // 吞键窗口已超时过期，异步触发卸载钩子且放行本次无关 Esc
                        sync_esc_hook_state();
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn load_tray_icon(style: i32, custom_path: &str) -> Option<tray_icon::Icon> {
    let custom_bytes = if style == 5 && !custom_path.trim().is_empty() {
        fs::read(custom_path).ok()
    } else {
        None
    };
    let bytes: &[u8] = custom_bytes
        .as_deref()
        .unwrap_or_else(|| builtin_tray_icon_bytes(style));
    if let Ok(img) = image::load_from_memory(bytes) {
        let resized = img
            .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .into_rgba8();
        if let Ok(icon) = tray_icon::Icon::from_rgba(resized.into_raw(), 32, 32) {
            return Some(icon);
        }
    }
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 2..30 {
        for x in 2..30 {
            let idx = (y * 32 + x) * 4;
            rgba[idx] = 0x00;
            rgba[idx + 1] = 0x67;
            rgba[idx + 2] = 0xC0;
            rgba[idx + 3] = 0xFF;
        }
    }
    tray_icon::Icon::from_rgba(rgba, 32, 32).ok()
}

/// 先全量解绑全部热键 ID，再统一注册新组合：确保互换两组热键（如 Alt+Q <-> Alt+W）不会互相占用失败
fn apply_hotkey_batch<U, R>(
    slots: &[(i32, &str, &str)],
    mut unregister: U,
    mut register: R,
) -> Vec<String>
where
    U: FnMut(i32),
    R: FnMut(i32, &str) -> bool,
{
    for &(id, _, _) in slots {
        unregister(id);
    }
    let mut failed = Vec::new();
    for &(id, label, spec) in slots {
        let trimmed = spec.trim();
        if !trimmed.is_empty() && !register(id, trimmed) {
            failed.push(format!("{label}({trimmed})"));
        }
    }
    failed
}

fn register_single_hotkey(hwnd: HWND, id: i32, spec: &str) -> bool {
    unsafe {
        if spec.trim().is_empty() {
            return true;
        }
        let Ok(parsed) = hotkey::parse_hotkey(spec) else {
            logger::log(format!("Hotkey parse failed: id={id} spec={spec}"));
            return false;
        };
        let mods = HOT_KEY_MODIFIERS(parsed.modifiers | MOD_NOREPEAT.0);
        let ok = RegisterHotKey(Some(hwnd), id, mods, parsed.vk).is_ok();
        if !ok {
            logger::log(format!("RegisterHotKey failed: id={id} spec={spec}"));
        }
        ok
    }
}

unsafe fn apply_hotkeys_and_clipboard_listener(
    hwnd: HWND,
    translate: &str,
    ocr: &str,
    ocr_copy: &str,
    replace: &str,
    double_ctrl_c: bool,
) {
    let eff_replace = if replace.trim().is_empty() {
        "Alt+T"
    } else {
        replace
    };

    let slots = [
        (HOTKEY_ID_TRANSLATE, "划词", translate),
        (HOTKEY_ID_OCR, "截图", ocr),
        (HOTKEY_ID_OCR_COPY, "纯OCR", ocr_copy),
        (HOTKEY_ID_REPLACE, "替换", eff_replace),
    ];
    let failed = apply_hotkey_batch(
        &slots,
        |id| unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id);
        },
        |id, spec| register_single_hotkey(hwnd, id, spec),
    );

    if !failed.is_empty() {
        let mut invalid = Vec::new();
        let mut occupied = Vec::new();
        for &(id, label, spec) in &slots {
            let trimmed = spec.trim();
            if trimmed.is_empty() {
                continue;
            }
            let tag = format!("{label}({trimmed})");
            if failed.contains(&tag) {
                if hotkey::parse_hotkey(trimmed).is_err() {
                    invalid.push(tag);
                } else {
                    let _ = id;
                    occupied.push(tag);
                }
            }
        }
        let mut parts = Vec::new();
        if !invalid.is_empty() {
            parts.push(format!("热键格式无效：{}", invalid.join("、")));
        }
        if !occupied.is_empty() {
            parts.push(format!("热键注册被占用：{}", occupied.join("、")));
        }
        let msg = if parts.is_empty() {
            format!("热键注册失败：{}", failed.join("、"))
        } else {
            parts.join("；")
        };
        logger::log(&msg);
        let dark = crate::state::is_windows_dark_mode();
        toast::show_toast_categorized("hotkey", msg, 3.0, dark, true);
    }

    DOUBLE_CTRL_C_ENABLED.store(double_ctrl_c, Ordering::Relaxed);
    if double_ctrl_c {
        if !CLIPBOARD_LISTENER_ACTIVE.swap(true, Ordering::AcqRel) {
            let _ = unsafe { AddClipboardFormatListener(hwnd) };
        }
    } else {
        if CLIPBOARD_LISTENER_ACTIVE.swap(false, Ordering::AcqRel) {
            let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
        }
        *DOUBLE_COPY_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

unsafe extern "system" fn bridge_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if let Some(tx) = BRIDGE_EVENT_TX.get() {
                match wparam.0 as i32 {
                    HOTKEY_ID_TRANSLATE => {
                        let (x, y) = get_cursor_pos();
                        let _ = tx.try_send(NativeEvent::TriggerTranslate {
                            cursor_x: x,
                            cursor_y: y,
                        });
                    }
                    HOTKEY_ID_OCR => {
                        let _ = tx.try_send(NativeEvent::TriggerOcrTranslate);
                    }
                    HOTKEY_ID_OCR_COPY => {
                        let _ = tx.try_send(NativeEvent::TriggerOcrCopy);
                    }
                    HOTKEY_ID_REPLACE => {
                        let _ = tx.try_send(NativeEvent::TriggerReplace);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_CLIPBOARDUPDATE => {
            if DOUBLE_CTRL_C_ENABLED.load(Ordering::Relaxed) && !clipboard::is_suppressed() {
                let fg = unsafe { GetForegroundWindow() };
                if !dnd::is_own_window(fg)
                    && let Some(text) = clipboard::fast_clipboard_text()
                {
                    let trimmed = text.trim().to_string();
                    if !trimmed.is_empty() {
                        let now = Instant::now();
                        let mut matched = false;
                        if let Ok(mut guard) = DOUBLE_COPY_STATE.lock() {
                            if let Some((prev_txt, prev_t)) = guard.as_ref() {
                                let ms = now.duration_since(*prev_t).as_millis();
                                if prev_txt == &trimmed && (80..=500).contains(&ms) {
                                    matched = true;
                                    *guard = None;
                                } else {
                                    *guard = Some((trimmed.clone(), now));
                                }
                            } else {
                                *guard = Some((trimmed.clone(), now));
                            }
                        }
                        if matched && let Some(tx) = BRIDGE_EVENT_TX.get() {
                            let (x, y) = get_cursor_pos();
                            let _ = tx.try_send(NativeEvent::TriggerDoubleCopy {
                                text: trimmed,
                                source_hwnd: fg.0 as isize,
                                cursor_x: x,
                                cursor_y: y,
                            });
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RELOAD_HOTKEYS => {
            let cmds: Vec<BridgeCommand> = {
                let mut q = pending_cmds().lock().unwrap_or_else(|e| e.into_inner());
                q.drain(..).collect()
            };
            for cmd in cmds {
                match cmd {
                    BridgeCommand::ReloadHotkeys {
                        translate,
                        ocr,
                        ocr_copy,
                        replace,
                        double_ctrl_c,
                    } => unsafe {
                        apply_hotkeys_and_clipboard_listener(
                            hwnd,
                            &translate,
                            &ocr,
                            &ocr_copy,
                            &replace,
                            double_ctrl_c,
                        );
                    },
                    BridgeCommand::SuspendHotkeys => unsafe {
                        for id in ALL_HOTKEY_IDS {
                            let _ = UnregisterHotKey(Some(hwnd), id);
                        }
                    },
                    BridgeCommand::RefreshTray(snap) => {
                        BRIDGE_TRAY.with(|cell| {
                            if let Some(tray) = cell.borrow().as_ref() {
                                if let Some(icon) =
                                    load_tray_icon(snap.tray_icon_style, &snap.custom_tray_icon_path)
                                {
                                    let _ = tray.set_icon(Some(icon));
                                }
                                let _ = tray.set_tooltip(Some(i18n::t("Str_TrayTooltip")));
                            }
                        });
                    }
                }
            }
            return LRESULT(0);
        }
        WM_SET_ESC_HOOK | WM_TIMER => {
            if msg == WM_TIMER && wparam.0 != TIMER_ID_ESC_SWALLOW_EXPIRE {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let now_ms = monotonic_now_ms();
            let want_hook = should_esc_hook_be_installed_at(now_ms);
            let mut slot = ESC_HOOK_RAW.lock().unwrap_or_else(|e| e.into_inner());
            if want_hook {
                if *slot == 0 {
                    let hmod = unsafe { GetModuleHandleW(None).unwrap_or_default() };
                    if let Ok(h) = unsafe {
                        SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(ll_keyboard_proc),
                            Some(hmod.into()),
                            0,
                        )
                    } {
                        *slot = h.0 as isize;
                    }
                }
                // 仅剩 SWALLOW_ESC_UNTIL_MS 维持钩子时，挂一个 850ms 定时器兜底自动卸载
                if UNPINNED_POPUP_COUNT.load(Ordering::Acquire) == 0
                    && !DELAYED_OCR_ACTIVE.load(Ordering::Acquire)
                {
                    unsafe {
                        let _ = SetTimer(
                            Some(hwnd),
                            TIMER_ID_ESC_SWALLOW_EXPIRE,
                            (ESC_SWALLOW_TTL_MS as u32) + 50,
                            None,
                        );
                    }
                }
            } else {
                clear_esc_swallow();
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ID_ESC_SWALLOW_EXPIRE);
                }
                if *slot != 0 {
                    let h = HHOOK(*slot as *mut _);
                    *slot = 0;
                    unsafe {
                        let _ = UnhookWindowsHookEx(h);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_ACTIVATE_INSTANCE => {
            if let Some(tx) = BRIDGE_EVENT_TX.get() {
                let ev = if wparam.0 == 2 {
                    NativeEvent::OpenComponents(None)
                } else {
                    NativeEvent::OpenSettings
                };
                let _ = tx.try_send(ev);
            }
            return LRESULT(0);
        }
        WM_BRIDGE_QUIT => {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 启动独立的 Win32 后台桥接线程：托盘、4 组全局热键、双击 Ctrl+C 剪贴板监听、Esc 低级钩子
pub fn start_native_bridge(
    tx: Sender<NativeEvent>,
    initial_hotkeys: BridgeCommand,
    initial_tray: TrayMenuSnapshot,
) -> std::sync::mpsc::Sender<BridgeCommand> {
    let _ = ESC_SENDER.set(tx.clone());
    let _ = BRIDGE_EVENT_TX.set(tx.clone());

    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<BridgeCommand>();

    // 命令转发线程：把 GPUI 发来的热键重载与托盘刷新命令通知到 message-only 窗口
    std::thread::Builder::new()
        .name("qt-bridge-cmd".into())
        .spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                pending_cmds()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(cmd);
                let raw = BRIDGE_MSG_HWND.load(Ordering::Acquire);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(raw as *mut _)),
                            WM_RELOAD_HOTKEYS,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        })
        .ok();

    let tx_tray = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            match button {
                MouseButton::Left => {
                    let _ = tx_tray.try_send(NativeEvent::OpenSettings);
                }
                MouseButton::Right => {
                    let (x, y) = get_cursor_pos();
                    let _ = tx_tray.try_send(NativeEvent::OpenTrayMenu {
                        cursor_x: x,
                        cursor_y: y,
                    });
                }
                _ => {}
            }
        }
    }));

    BRIDGE_SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    BRIDGE_READY.store(false, Ordering::Release);

    let bridge_handle = std::thread::Builder::new()
        .name("qt-win32-bridge".into())
        .spawn(move || unsafe {
            let class_name: Vec<u16> = "QuickTransGpuiMsgSink\0".encode_utf16().collect();
            let hmod = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(bridge_wnd_proc),
                hInstance: hmod.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            let msg_hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hmod.into()),
                None,
            )
            .unwrap_or_default();

            if msg_hwnd.0.is_null() {
                logger::log("Failed to create win32 bridge message window; exiting bridge thread");
                BRIDGE_MSG_HWND.store(0, Ordering::Release);
                BRIDGE_READY.store(true, Ordering::Release);
                return;
            }

            BRIDGE_MSG_HWND.store(msg_hwnd.0 as isize, Ordering::Release);
            BRIDGE_READY.store(true, Ordering::Release);

            if let BridgeCommand::ReloadHotkeys {
                translate,
                ocr,
                ocr_copy,
                replace,
                double_ctrl_c,
            } = initial_hotkeys
            {
                apply_hotkeys_and_clipboard_listener(
                    msg_hwnd,
                    &translate,
                    &ocr,
                    &ocr_copy,
                    &replace,
                    double_ctrl_c,
                );
            }

            // 创建托盘图标（支持 1-5 样式；右键菜单改由 GPUI 轻量自绘窗口承接，不挂载 Win32 原生菜单）
            let mut tray_builder = TrayIconBuilder::new()
                .with_tooltip(i18n::t("Str_TrayTooltip"));
            if let Some(icon) = load_tray_icon(
                initial_tray.tray_icon_style,
                &initial_tray.custom_tray_icon_path,
            ) {
                tray_builder = tray_builder.with_icon(icon);
            }
            let built_tray = tray_builder.build().ok();
            BRIDGE_TRAY.with(|cell| {
                *cell.borrow_mut() = built_tray;
            });

            // 消化启动竞态期间积压的指令
            let _ = PostMessageW(Some(msg_hwnd), WM_RELOAD_HOTKEYS, WPARAM(0), LPARAM(0));

            if !BRIDGE_SHUTDOWN_REQUESTED.load(Ordering::Acquire) {
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            BRIDGE_TRAY.with(|cell| {
                cell.borrow_mut().take();
            });
            if CLIPBOARD_LISTENER_ACTIVE.swap(false, Ordering::AcqRel) {
                let _ = RemoveClipboardFormatListener(msg_hwnd);
            }
            for id in ALL_HOTKEY_IDS {
                let _ = UnregisterHotKey(Some(msg_hwnd), id);
            }
            let _ = KillTimer(Some(msg_hwnd), TIMER_ID_ESC_SWALLOW_EXPIRE);
            clear_esc_swallow();
            let hook_raw = {
                let mut slot = ESC_HOOK_RAW.lock().unwrap_or_else(|e| e.into_inner());
                let prev = *slot;
                *slot = 0;
                prev
            };
            if hook_raw != 0 {
                let _ = UnhookWindowsHookEx(HHOOK(hook_raw as *mut _));
            }
            let _ = DestroyWindow(msg_hwnd);
            BRIDGE_MSG_HWND.store(0, Ordering::Release);
            BRIDGE_READY.store(true, Ordering::Release);
        });

    match bridge_handle {
        Ok(h) => {
            *BRIDGE_THREAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
        }
        Err(e) => {
            BRIDGE_READY.store(true, Ordering::Release);
            logger::log(format!("Failed to spawn win32 bridge thread: {e}"));
        }
    }

    cmd_tx
}

/// 优雅关闭 Win32 后台桥接线程：联动关闭标志与就绪等待，确保未建窗或建窗失败时也能安全退出不死等
pub fn shutdown_native_bridge() {
    BRIDGE_SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    let handle = BRIDGE_THREAD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(handle) = handle {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !BRIDGE_READY.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let raw = BRIDGE_MSG_HWND.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_BRIDGE_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        let _ = handle.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_coverage_ratio_handles_all_geometry_cases() {
        let popup = (100, 100, 500, 400); // 400 x 300 = 120_000
        // 完全不重叠（分屏/副屏）
        assert_eq!(rect_coverage_ratio(popup, (600, 100, 1200, 700)), 0.0);
        // 仅遮挡一半（50%）
        let half = rect_coverage_ratio(popup, (100, 100, 300, 400));
        assert!((half - 0.5).abs() < 1e-6);
        // 遮挡 90%（未达 95% 阈值）
        let ninety = rect_coverage_ratio(popup, (140, 100, 500, 400));
        assert!((ninety - 0.90).abs() < 1e-6);
        assert!(ninety < 0.95);
        // 恰好 95% 覆盖（宽 380 / 400 = 0.95）
        let exact95 = rect_coverage_ratio(popup, (120, 100, 500, 400));
        assert!((exact95 - 0.95).abs() < 1e-6);
        assert!(exact95 >= 0.95);
        // 完全覆盖（外部窗口比浮窗更大）
        assert_eq!(rect_coverage_ratio(popup, (0, 0, 1920, 1080)), 1.0);
        // 负坐标副屏完全覆盖
        assert_eq!(
            rect_coverage_ratio((-1200, 100, -700, 500), (-1920, 0, 0, 1080)),
            1.0
        );
        // 非法零面积浮窗
        assert_eq!(rect_coverage_ratio((100, 100, 100, 400), (0, 0, 1000, 1000)), 0.0);
    }

    #[test]
    fn staggered_origin_shifts_when_too_close_and_clamps_to_work_area() {
        let work = (0, 0, 1920, 1040);
        // 无冲突保持原位
        assert_eq!(
            compute_staggered_origin(200, 200, 580, 400, work, 14, &[(600, 200)], 24, 28),
            (200, 200)
        );
        // 与现有浮窗完全重合 -> 向右下顺移 (28, 28)
        assert_eq!(
            compute_staggered_origin(200, 200, 580, 400, work, 14, &[(200, 200)], 24, 28),
            (228, 228)
        );
        // 连续两个浮窗占坑 -> 连续顺移两次
        assert_eq!(
            compute_staggered_origin(
                200,
                200,
                580,
                400,
                work,
                14,
                &[(200, 200), (228, 228)],
                24,
                28
            ),
            (256, 256)
        );
        // 贴近右下边界仍约束在工作区内
        let (sx, sy) = compute_staggered_origin(
            1400,
            700,
            580,
            400,
            work,
            14,
            &[(1326, 626)],
            24,
            28,
        );
        assert!(sx >= 14 && sx + 580 + 14 <= 1920);
        assert!(sy >= 14 && sy + 400 + 14 <= 1040);
    }

    #[test]
    fn custom_icon_import_generates_five_resolutions_ico() {
        let dir = std::env::temp_dir().join(format!("qt_ico_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("input.png");
        let dst = dir.join("custom-tray.ico");

        let img = image::RgbaImage::from_fn(120, 80, |x, y| {
            image::Rgba([(x % 255) as u8, (y % 255) as u8, 180, 255])
        });
        img.save(&src).unwrap();

        import_custom_icon_to_ico(&src, &dst).unwrap();
        let raw = fs::read(&dst).unwrap();
        assert!(raw.len() > 6 + 16 * 5);
        assert_eq!(u16::from_le_bytes([raw[0], raw[1]]), 0);
        assert_eq!(u16::from_le_bytes([raw[2], raw[3]]), 1);
        assert_eq!(u16::from_le_bytes([raw[4], raw[5]]), 5);
        let dims: Vec<u8> = (0..5).map(|i| raw[6 + i * 16]).collect();
        assert_eq!(dims, vec![16, 24, 32, 48, 0]); // 0 represents 256px in ICO header
        assert!(image::load_from_memory(&raw).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotkey_batch_unregisters_all_before_register_allowing_swap() {
        // 模拟 Windows 全局热键表（按组合键唯一占用）
        let os_table = RefCell::new(HashMap::<i32, hotkey::ParsedHotkey>::new());
        os_table
            .borrow_mut()
            .insert(HOTKEY_ID_TRANSLATE, hotkey::parse_hotkey("Alt+Q").unwrap());
        os_table
            .borrow_mut()
            .insert(HOTKEY_ID_OCR, hotkey::parse_hotkey("Alt+W").unwrap());

        // 互换 Alt+Q <-> Alt+W：先全量解绑再注册必须 0 冲突
        let swapped = [
            (HOTKEY_ID_TRANSLATE, "划词", "Alt+W"),
            (HOTKEY_ID_OCR, "截图", "Alt+Q"),
            (HOTKEY_ID_OCR_COPY, "纯OCR", ""),
            (HOTKEY_ID_REPLACE, "替换", "Alt+T"),
        ];
        let failed = apply_hotkey_batch(
            &swapped,
            |id| {
                os_table.borrow_mut().remove(&id);
            },
            |id, spec| {
                let Ok(parsed) = hotkey::parse_hotkey(spec) else {
                    return false;
                };
                let mut tbl = os_table.borrow_mut();
                if tbl.values().any(|&v| v == parsed) {
                    return false;
                }
                tbl.insert(id, parsed);
                true
            },
        );
        assert!(failed.is_empty(), "swapping hotkeys should not fail: {failed:?}");
        let tbl = os_table.borrow();
        assert_eq!(
            tbl.get(&HOTKEY_ID_TRANSLATE).copied(),
            Some(hotkey::parse_hotkey("Alt+W").unwrap())
        );
        assert_eq!(
            tbl.get(&HOTKEY_ID_OCR).copied(),
            Some(hotkey::parse_hotkey("Alt+Q").unwrap())
        );
    }

    #[test]
    fn esc_swallow_expires_after_ttl_and_clears_on_unhook() {
        UNPINNED_POPUP_COUNT.store(0, Ordering::Release);
        DELAYED_OCR_ACTIVE.store(false, Ordering::Release);
        clear_esc_swallow();

        arm_esc_swallow_at(1000);
        assert!(is_esc_swallow_active_at(1000));
        assert!(is_esc_swallow_active_at(1799));
        assert!(should_esc_hook_be_installed_at(1799));

        // 超过 800ms TTL 后自动过期并清零，不再吞后续无关 Esc，且允许卸载钩子
        assert!(!is_esc_swallow_active_at(1800));
        assert_eq!(SWALLOW_ESC_UNTIL_MS.load(Ordering::Acquire), 0);
        assert!(!should_esc_hook_be_installed_at(1800));

        // 正常收到 KEYUP 立即消费并清零
        arm_esc_swallow_at(2000);
        assert!(consume_esc_swallow_at(2100));
        assert!(!is_esc_swallow_active_at(2100));

        // 卸载钩子路径显式清零
        arm_esc_swallow_at(3000);
        clear_esc_swallow();
        assert!(!is_esc_swallow_active_at(3001));
    }

    #[test]
    fn cleanup_hwnd_caches_removes_ime_and_dwm_entries() {
        let fake_hwnd: isize = 0x0012_3456;
        SAVED_IME_HIMC
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap()
            .insert(fake_hwnd, 0x00AB_CDEF);
        DWM_DARK_CACHE
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap()
            .insert(fake_hwnd, true);

        cleanup_hwnd_caches(fake_hwnd);

        assert!(
            !SAVED_IME_HIMC
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .contains_key(&fake_hwnd)
        );
        assert!(
            !DWM_DARK_CACHE
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .contains_key(&fake_hwnd)
        );
    }

    #[test]
    fn shutdown_native_bridge_does_not_hang_without_window() {
        // 1. 未启动桥接线程时调用必须立即返回
        shutdown_native_bridge();

        // 2. 模拟桥接线程尚未建窗（BRIDGE_MSG_HWND == 0）即收到关闭信号（如早期失败或 CreateWindowExW 失败）
        BRIDGE_MSG_HWND.store(0, Ordering::Release);
        BRIDGE_READY.store(false, Ordering::Release);
        BRIDGE_SHUTDOWN_REQUESTED.store(false, Ordering::Release);

        let dummy = std::thread::spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !BRIDGE_SHUTDOWN_REQUESTED.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            BRIDGE_READY.store(true, Ordering::Release);
        });
        *BRIDGE_THREAD.lock().unwrap() = Some(dummy);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            shutdown_native_bridge();
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown_native_bridge hung without message window");
    }
}
