use std::collections::BTreeMap;
use std::mem::size_of;
use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_CAPTION,
};
use windows::core::{BOOL, PWSTR};

use crate::core::config::AppConfig;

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
        return if covers_monitor || is_d3d_exclusive {
            FullscreenKind::Video
        } else {
            FullscreenKind::None
        };
    }
    if is_d3d_exclusive && !SHELL_OR_PRODUCTIVITY.contains(&proc.as_str()) {
        return FullscreenKind::Game;
    }
    if covers_monitor && is_borderless && !SHELL_OR_PRODUCTIVITY.contains(&proc.as_str()) {
        return FullscreenKind::Game;
    }
    FullscreenKind::None
}

pub fn get_window_process_name(hwnd: HWND) -> String {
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
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            normalize_process_name(&full)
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

/// 枚举当前正在运行的有可见顶层窗口的桌面应用 `(process_name, title)`，自动排除本进程与系统外壳（P2-8）
pub fn get_running_apps() -> Vec<(String, String)> {
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let map = unsafe { &mut *(lparam.0 as *mut BTreeMap<String, String>) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } || is_own_window(hwnd) {
            return BOOL(1);
        }
        let tlen = unsafe { GetWindowTextLengthW(hwnd) };
        if tlen <= 0 {
            return BOOL(1);
        }
        let cls = get_window_class(hwnd);
        if SHELL_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&cls)) {
            return BOOL(1);
        }
        let proc_name = get_window_process_name(hwnd);
        if proc_name.is_empty()
            || matches!(
                proc_name.as_str(),
                "explorer" | "applicationframehost" | "shellexperiencehost" | "textinputhost"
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
            map.entry(proc_name).or_insert(title);
        }
        BOOL(1)
    }

    let mut apps: BTreeMap<String, String> = BTreeMap::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut apps as *mut _ as isize));
    }
    apps.into_iter().collect()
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
    let proc_name = get_window_process_name(fg);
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

    match classify_fullscreen(&proc_name, covers_monitor, is_borderless, is_d3d_exclusive) {
        FullscreenKind::Video if cfg.dnd_fullscreen_video => {
            Some(format!("全屏视频 ({proc_name})"))
        }
        FullscreenKind::Game if cfg.dnd_fullscreen_game => Some(format!("全屏游戏 ({proc_name})")),
        _ => None,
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
}
