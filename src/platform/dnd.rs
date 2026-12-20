use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, SelectObject,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, QUNS_RUNNING_D3D_FULL_SCREEN, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGetFileInfoW, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
    GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HICON, IsIconic, IsWindowVisible, WS_CAPTION, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use crate::core::config::AppConfig;

#[derive(Clone, Debug)]
pub struct RunningAppInfo {
    pub process_name: String,
    pub display_name: String,
    pub icon_rgba: Option<Arc<Vec<u8>>>,
}

#[derive(Clone)]
struct CachedAppMeta {
    friendly_name: Option<String>,
    icon_rgba: Option<Arc<Vec<u8>>>,
}

static APP_META_CACHE: OnceLock<Mutex<HashMap<String, CachedAppMeta>>> = OnceLock::new();

#[derive(Default)]
struct RecentFullscreenBlocked {
    processes: Vec<String>,
    last: Option<(String, String)>,
}

static RECENT_FULLSCREEN_BLOCKED: OnceLock<Mutex<RecentFullscreenBlocked>> = OnceLock::new();

fn app_meta_cache() -> &'static Mutex<HashMap<String, CachedAppMeta>> {
    APP_META_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn recent_fullscreen_blocked() -> &'static Mutex<RecentFullscreenBlocked> {
    RECENT_FULLSCREEN_BLOCKED.get_or_init(|| Mutex::new(RecentFullscreenBlocked::default()))
}

/// 记录本次会话中因全屏免打扰规则拦截过的进程名及友好名称
pub fn record_fullscreen_blocked(process_name: &str, display_name: &str) {
    let norm = normalize_process_name(process_name);
    if norm.is_empty() {
        return;
    }
    let shown = if display_name.trim().is_empty() {
        norm.clone()
    } else {
        display_name.trim().to_string()
    };
    let mut state = recent_fullscreen_blocked()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !state.processes.iter().any(|p| p == &norm) {
        state.processes.push(norm.clone());
    }
    state.last = Some((norm, shown));
}

/// 本次运行中曾触发过全屏自动屏蔽的进程名集合（小写无 .exe）
pub fn recent_fullscreen_blocked_set() -> HashSet<String> {
    let state = recent_fullscreen_blocked()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state.processes.iter().cloned().collect()
}

/// 获取最近一次因全屏规则被拦截且尚未加入白名单的 `(process_name, display_name)`
pub fn last_unwhitelisted_fullscreen_blocked(whitelist: &[String]) -> Option<(String, String)> {
    let state = recent_fullscreen_blocked()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (proc_name, display_name) = state.last.as_ref()?;
    let already_allowed = whitelist
        .iter()
        .any(|w| normalize_process_name(w) == *proc_name);
    if already_allowed {
        None
    } else {
        Some((proc_name.clone(), display_name.clone()))
    }
}

pub fn is_in_fullscreen_whitelist(cfg: &AppConfig, process_name: &str) -> bool {
    let norm = normalize_process_name(process_name);
    if norm.is_empty() {
        return false;
    }
    cfg.dnd_fullscreen_whitelist
        .iter()
        .any(|w| normalize_process_name(w) == norm)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DndDecision {
    Allow,
    Blacklist(String),
    Fullscreen(String),
}

/// 纯函数免打扰决策：先查手动黑名单，再查全屏放行白名单，最后按全屏分类决定是否拦截
pub fn evaluate_dnd_decision(
    cfg: &AppConfig,
    process_name: &str,
    fs_kind: FullscreenKind,
) -> DndDecision {
    let proc_name = normalize_process_name(process_name);
    if proc_name.is_empty() {
        return DndDecision::Allow;
    }

    if cfg.dnd_blacklist_enabled && !cfg.dnd_blacklist_processes.is_empty() {
        for entry in &cfg.dnd_blacklist_processes {
            let norm = normalize_process_name(entry);
            if !norm.is_empty() && norm == proc_name {
                return DndDecision::Blacklist(format!("黑名单程序 ({proc_name})"));
            }
        }
    }

    if !cfg.dnd_fullscreen_game && !cfg.dnd_fullscreen_video {
        return DndDecision::Allow;
    }

    if is_in_fullscreen_whitelist(cfg, &proc_name) {
        return DndDecision::Allow;
    }

    match fs_kind {
        FullscreenKind::Video if cfg.dnd_fullscreen_video => {
            DndDecision::Fullscreen(format!("全屏视频 ({proc_name})"))
        }
        FullscreenKind::Game if cfg.dnd_fullscreen_game => {
            DndDecision::Fullscreen(format!("全屏游戏 ({proc_name})"))
        }
        _ => DndDecision::Allow,
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FullscreenKind {
    None,
    Game,
    Video,
}

const VIDEO_OR_BROWSER: &[&str] = &[
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "arc",
    "waterfox",
    "librewolf",
    "360chrome",
    "360chromex",
    "360se",
    "qqbrowser",
    "quark",
    "ucbrowser",
    "sogouexplorer",
    "potplayermini64",
    "potplayermini",
    "potplayer",
    "vlc",
    "mpv",
    "mpvnet",
    "mpc-hc64",
    "mpc-hc",
    "mpc-be64",
    "mpc-be",
    "kodi",
    "wmplayer",
    "video.ui",
    "microsoft.media.player",
    "bilibili",
    "iqiyi",
    "qyplayer",
    "qqlive",
    "tenvideo",
    "youkumedia",
    "youku",
    "dandanplay",
    "zyplayer",
    "douyin",
    "plex",
    "jellyfinmediaplayer",
    "emby.theater",
    "netflix",
];

const SHELL_OR_PRODUCTIVITY: &[&str] = &[
    "quicktrans",
    "quicktrans-gpui",
    "explorer",
    "searchhost",
    "startmenuexperiencehost",
    "shellexperiencehost",
    "textinputhost",
    "applicationframehost",
    "lockapp",
    "systemsettings",
    "code",
    "cursor",
    "devenv",
    "rider64",
    "idea64",
    "pycharm64",
    "webstorm64",
    "clion64",
    "notepad",
    "notepad++",
    "sublime_text",
    "typora",
    "obsidian",
    "notion",
    "wps",
    "et",
    "wpp",
    "winword",
    "excel",
    "powerpnt",
    "onenote",
    "acrobat",
    "foxitpdfreader",
    "windowsterminal",
    "wt",
    "cmd",
    "powershell",
    "pwsh",
    "mstsc",
];

const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "DV2ControlHost",
];

pub fn normalize_process_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    let name = Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| trimmed.to_string());
    let lo = name.to_ascii_lowercase();
    lo.strip_suffix(".exe").unwrap_or(&lo).trim().to_string()
}

pub fn classify_fullscreen(
    process_name: &str,
    covers_monitor: bool,
    is_borderless: bool,
    is_d3d_exclusive: bool,
) -> FullscreenKind {
    let proc = normalize_process_name(process_name);
    if proc.is_empty() {
        return FullscreenKind::None;
    }
    if VIDEO_OR_BROWSER.contains(&proc.as_str()) {
        // 浏览器/播放器必须满足覆盖整屏且无边框（或当前前景窗本身处于 D3D 独占覆盖整屏），
        // 避免副屏无任务栏 / 自动隐藏任务栏下的普通最大化带边框浏览器被误判为全屏视频
        return if covers_monitor && (is_borderless || is_d3d_exclusive) {
            FullscreenKind::Video
        } else {
            FullscreenKind::None
        };
    }
    // 多屏下 QUNS_RUNNING_D3D_FULL_SCREEN 为系统全局状态，必须同时校验当前前景窗口覆盖所在屏幕
    if is_d3d_exclusive && covers_monitor && !SHELL_OR_PRODUCTIVITY.contains(&proc.as_str()) {
        return FullscreenKind::Game;
    }
    if covers_monitor && is_borderless && !SHELL_OR_PRODUCTIVITY.contains(&proc.as_str()) {
        return FullscreenKind::Game;
    }
    FullscreenKind::None
}

pub fn get_window_process_path(hwnd: HWND) -> String {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return String::new();
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

pub fn get_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let n = GetClassNameW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

pub fn is_own_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid != 0 && pid == std::process::id()
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_version_string(buf: &[u8], sub_block: &str) -> Option<String> {
    let wide = to_wide_null(sub_block);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len: u32 = 0;
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const c_void,
            PCWSTR(wide.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
    };
    if !ok || ptr.is_null() || len == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
    let text = String::from_utf16_lossy(slice)
        .trim_end_matches('\0')
        .trim()
        .to_string();
    if text.is_empty() || text.eq_ignore_ascii_case("application") {
        None
    } else {
        Some(text)
    }
}

fn read_exe_friendly_name(exe_path: &str) -> Option<String> {
    if exe_path.is_empty() {
        return None;
    }
    let wide = to_wide_null(exe_path);
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle)) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide.as_ptr()),
            Some(0),
            size,
            buf.as_mut_ptr() as *mut c_void,
        )
        .is_err()
    } {
        return None;
    }

    let mut lang_cps: Vec<(u16, u16)> = Vec::new();
    let trans_key = to_wide_null("\\VarFileInfo\\Translation");
    let mut trans_ptr: *mut c_void = std::ptr::null_mut();
    let mut trans_len: u32 = 0;
    if unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const c_void,
            PCWSTR(trans_key.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
        .as_bool()
    } && !trans_ptr.is_null()
        && trans_len >= 4
    {
        let count = (trans_len as usize) / 4;
        let pairs = unsafe { std::slice::from_raw_parts(trans_ptr as *const [u16; 2], count) };
        for &[lang, cp] in pairs {
            lang_cps.push((lang, cp));
        }
    }
    for fallback in [(0x0804, 0x04B0), (0x0409, 0x04B0), (0x0409, 0x04E4), (0x0000, 0x04B0)] {
        if !lang_cps.contains(&fallback) {
            lang_cps.push(fallback);
        }
    }

    for (lang, cp) in &lang_cps {
        let key = format!("\\StringFileInfo\\{lang:04X}{cp:04X}\\FileDescription");
        if let Some(s) = read_version_string(&buf, &key) {
            return Some(s);
        }
    }
    for (lang, cp) in &lang_cps {
        let key = format!("\\StringFileInfo\\{lang:04X}{cp:04X}\\ProductName");
        if let Some(s) = read_version_string(&buf, &key) {
            return Some(s);
        }
    }
    None
}

fn hicon_to_rgba_24(hicon: HICON) -> Option<Vec<u8>> {
    const SIZE: i32 = 24;
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            let _ = DeleteDC(hdc);
            return None;
        };
        if bits_ptr.is_null() {
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);
            return None;
        }
        let byte_len = (SIZE * SIZE * 4) as usize;
        std::ptr::write_bytes(bits_ptr as *mut u8, 0, byte_len);

        let old = SelectObject(hdc, hbmp.into());
        let drawn = DrawIconEx(hdc, 0, 0, hicon, SIZE, SIZE, 0, None, DI_NORMAL).is_ok();
        let mut rgba = if drawn {
            let slice = std::slice::from_raw_parts(bits_ptr as *const u8, byte_len);
            slice.to_vec()
        } else {
            Vec::new()
        };
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(hdc);

        if rgba.len() != byte_len {
            return None;
        }
        // BGRA -> RGBA，并兼容不含 Alpha 通道的传统图标
        let mut any_alpha = false;
        let mut any_rgb = false;
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            if px[3] != 0 {
                any_alpha = true;
            }
            if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                any_rgb = true;
            }
        }
        if !any_alpha && !any_rgb {
            return None;
        }
        if !any_alpha {
            for px in rgba.as_chunks_mut::<4>().0 {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            }
        }
        Some(rgba)
    }
}

fn extract_exe_icon_rgba(exe_path: &str) -> Option<Arc<Vec<u8>>> {
    if exe_path.is_empty() {
        return None;
    }
    let wide = to_wide_null(exe_path);
    let mut shfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    let mut hicon = if res != 0 && !shfi.hIcon.is_invalid() {
        shfi.hIcon
    } else {
        HICON::default()
    };
    if hicon.is_invalid() {
        let mut extracted = HICON::default();
        let n = unsafe { ExtractIconExW(PCWSTR(wide.as_ptr()), 0, Some(&mut extracted), None, 1) };
        if n > 0 && !extracted.is_invalid() {
            hicon = extracted;
        }
    }
    if hicon.is_invalid() {
        return None;
    }
    let rgba = hicon_to_rgba_24(hicon).map(Arc::new);
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    rgba
}

fn load_or_cache_app_meta(proc_name: &str, exe_path: &str) -> CachedAppMeta {
    if let Ok(guard) = app_meta_cache().lock()
        && let Some(cached) = guard.get(proc_name)
    {
        return cached.clone();
    }
    let meta = CachedAppMeta {
        friendly_name: read_exe_friendly_name(exe_path),
        icon_rgba: extract_exe_icon_rgba(exe_path),
    };
    if let Ok(mut guard) = app_meta_cache().lock() {
        guard.insert(proc_name.to_string(), meta.clone());
    }
    meta
}

/// 枚举当前正在运行的有可见顶层窗口的桌面应用，过滤工具窗与 DWM 隐藏窗，附带真实 24×24 图标与友好名称
pub fn get_running_apps() -> Vec<RunningAppInfo> {
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let map = unsafe { &mut *(lparam.0 as *mut BTreeMap<String, (String, String)>) };
        let is_iconic = unsafe { IsIconic(hwnd).as_bool() };
        let is_visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        if (!is_visible && !is_iconic) || is_own_window(hwnd) {
            return BOOL(1);
        }
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        // 最小化到任务栏的正常应用（IsIconic）一律保留；仅过滤非最小化且被 DWM 隐藏的后台/壳窗口
        if !is_iconic {
            let mut cloaked: u32 = 0;
            let cloaked_ok = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    &mut cloaked as *mut u32 as *mut c_void,
                    size_of::<u32>() as u32,
                )
                .is_ok()
            };
            if cloaked_ok && cloaked != 0 {
                return BOOL(1);
            }
        }
        let tlen = unsafe { GetWindowTextLengthW(hwnd) };
        if tlen <= 0 {
            return BOOL(1);
        }
        let cls = get_window_class(hwnd);
        if SHELL_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&cls)) {
            return BOOL(1);
        }
        let exe_path = get_window_process_path(hwnd);
        let proc_name = normalize_process_name(&exe_path);
        if proc_name.is_empty()
            || matches!(
                proc_name.as_str(),
                "explorer"
                    | "applicationframehost"
                    | "shellexperiencehost"
                    | "startmenuexperiencehost"
                    | "searchhost"
                    | "textinputhost"
                    | "microsoft.cmdpal.ui"
                    | "powertoys.quickaccess"
            )
        {
            return BOOL(1);
        }
        let mut buf = vec![0u16; (tlen as usize) + 1];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        let title = if copied > 0 {
            String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string()
        } else {
            String::new()
        };
        if !title.is_empty() {
            map.entry(proc_name).or_insert((exe_path, title));
        }
        BOOL(1)
    }

    let mut raw_apps: BTreeMap<String, (String, String)> = BTreeMap::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut raw_apps as *mut _ as isize));
    }

    let mut out: Vec<RunningAppInfo> = raw_apps
        .into_iter()
        .map(|(proc_name, (exe_path, title))| {
            let meta = load_or_cache_app_meta(&proc_name, &exe_path);
            let display_name = meta
                .friendly_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if !title.is_empty() {
                        title
                    } else {
                        proc_name.clone()
                    }
                });
            RunningAppInfo {
                process_name: proc_name,
                display_name,
                icon_rgba: meta.icon_rgba,
            }
        })
        .collect();

    out.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.process_name.cmp(&b.process_name))
    });
    out
}

/// 按需检测当前前台应用是否命中免打扰规则，命中返回原因文本
pub fn should_block(cfg: &AppConfig) -> Option<String> {
    let has_blacklist = cfg.dnd_blacklist_enabled && !cfg.dnd_blacklist_processes.is_empty();
    if !cfg.dnd_fullscreen_game && !cfg.dnd_fullscreen_video && !has_blacklist {
        return None;
    }

    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() || is_own_window(fg) {
        return None;
    }
    let exe_path = get_window_process_path(fg);
    let proc_name = normalize_process_name(&exe_path);
    if proc_name.is_empty() {
        return None;
    }

    if has_blacklist {
        for entry in &cfg.dnd_blacklist_processes {
            let norm = normalize_process_name(entry);
            if !norm.is_empty() && norm == proc_name {
                return Some(format!("黑名单程序 ({proc_name})"));
            }
        }
    }

    if !cfg.dnd_fullscreen_game && !cfg.dnd_fullscreen_video {
        return None;
    }

    if is_in_fullscreen_whitelist(cfg, &proc_name) {
        return None;
    }

    let cls = get_window_class(fg);
    if SHELL_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&cls)) {
        return None;
    }

    let is_d3d_exclusive = unsafe {
        SHQueryUserNotificationState()
            .map(|st| st == QUNS_RUNNING_D3D_FULL_SCREEN)
            .unwrap_or(false)
    };

    let mut covers_monitor = false;
    let mut is_borderless = false;
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_ok() {
            let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !mon.is_invalid() && GetMonitorInfoW(mon, &mut mi).as_bool() {
                let m = mi.rcMonitor;
                covers_monitor = rect.left <= m.left + 2
                    && rect.top <= m.top + 2
                    && rect.right >= m.right - 2
                    && rect.bottom >= m.bottom - 2;
            }
            let style = GetWindowLongW(fg, GWL_STYLE) as u32;
            is_borderless = (style & WS_CAPTION.0) != WS_CAPTION.0;
        }
    }

    let fs_kind = classify_fullscreen(&proc_name, covers_monitor, is_borderless, is_d3d_exclusive);
    match evaluate_dnd_decision(cfg, &proc_name, fs_kind) {
        DndDecision::Fullscreen(reason) => {
            let meta = load_or_cache_app_meta(&proc_name, &exe_path);
            let display = meta
                .friendly_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| proc_name.clone());
            record_fullscreen_blocked(&proc_name, &display);
            Some(reason)
        }
        DndDecision::Blacklist(reason) => Some(reason),
        DndDecision::Allow => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dnd_classification_matches_csharp() {
        assert_eq!(
            normalize_process_name(r#"C:\Games\YuanShen.EXE"#),
            "yuanshen"
        );
        assert_eq!(
            classify_fullscreen("chrome.exe", true, true, false),
            FullscreenKind::Video
        );
        assert_eq!(
            classify_fullscreen("YuanShen.exe", true, true, false),
            FullscreenKind::Game
        );
        assert_eq!(
            classify_fullscreen("code.exe", true, true, false),
            FullscreenKind::None
        );
    }

    #[test]
    fn fullscreen_whitelist_skips_fullscreen_block_but_respects_manual_blacklist() {
        let mut cfg = AppConfig {
            dnd_fullscreen_game: true,
            dnd_fullscreen_video: true,
            dnd_blacklist_enabled: true,
            dnd_blacklist_processes: vec!["blockedapp".into()],
            dnd_fullscreen_whitelist: vec!["yuanshen".into(), "chrome".into()],
            ..Default::default()
        };
        // 白名单命中时跳过全屏游戏/视频拦截
        assert_eq!(
            evaluate_dnd_decision(&cfg, "YuanShen.exe", FullscreenKind::Game),
            DndDecision::Allow
        );
        assert_eq!(
            evaluate_dnd_decision(&cfg, "chrome.exe", FullscreenKind::Video),
            DndDecision::Allow
        );
        // 未在白名单中的全屏游戏仍被拦截
        assert!(matches!(
            evaluate_dnd_decision(&cfg, "eldenring.exe", FullscreenKind::Game),
            DndDecision::Fullscreen(_)
        ));
        // 若进程同时在手动黑名单与全屏白名单中，手动黑名单优先拦截
        cfg.dnd_fullscreen_whitelist.push("blockedapp".into());
        assert!(matches!(
            evaluate_dnd_decision(&cfg, "BlockedApp.exe", FullscreenKind::Game),
            DndDecision::Blacklist(_)
        ));
    }

    #[test]
    fn maximized_browser_and_non_covering_d3d_window_not_blocked() {
        // 副屏无任务栏 / 自动隐藏任务栏下的普通最大化带边框浏览器不得误判为全屏视频
        assert_eq!(
            classify_fullscreen("msedge.exe", true, false, false),
            FullscreenKind::None
        );
        assert_eq!(
            classify_fullscreen("chrome.exe", true, false, false),
            FullscreenKind::None
        );
        // 真正无边框全屏（F11 / 全屏播放器）仍正确识别为全屏视频
        assert_eq!(
            classify_fullscreen("msedge.exe", true, true, false),
            FullscreenKind::Video
        );
        // 多屏场景：屏幕 1 在跑 D3D 全屏，屏幕 2 的普通非全屏前景窗口（covers_monitor=false）不得被连坐拦截
        assert_eq!(
            classify_fullscreen("msedge.exe", false, false, true),
            FullscreenKind::None
        );
        assert_eq!(
            classify_fullscreen("Discord.exe", false, false, true),
            FullscreenKind::None
        );
        // 当前前景窗口本身处于 D3D 独占且覆盖屏幕时，正常判定为游戏/视频全屏
        assert_eq!(
            classify_fullscreen("YuanShen.exe", true, false, true),
            FullscreenKind::Game
        );
    }
}
