use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, DeleteObject, DrawTextW, Ellipse, EndPaint, FW_MEDIUM, FillRect, GetMonitorInfoW,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, PS_SOLID,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, HWND_MESSAGE, HWND_TOPMOST, KillTimer, LWA_ALPHA, MSG, PostMessageW,
    RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetLayeredWindowAttributes, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

const TIMER_ID_CLOSE: usize = 1;
const WM_TOAST_ENQUEUE: u32 = WM_APP + 21;
const MAX_SLOTS: usize = 2;

#[derive(Clone)]
struct ToastRequest {
    category: String,
    text: String,
    duration_ms: u32,
    dark: bool,
    is_error: bool,
}

#[derive(Clone)]
struct ToastSlot {
    category: String,
    hwnd: isize,
    text: String,
    dark: bool,
    is_error: bool,
    scale: f32,
    width: i32,
    height: i32,
    work_rect: RECT,
}

static PENDING_QUEUE: OnceLock<Mutex<VecDeque<ToastRequest>>> = OnceLock::new();
static HOST_HWND: Mutex<isize> = Mutex::new(0);
static ACTIVE_SLOTS: OnceLock<Mutex<Vec<ToastSlot>>> = OnceLock::new();
static HOST_STARTED: OnceLock<()> = OnceLock::new();

fn queue() -> &'static Mutex<VecDeque<ToastRequest>> {
    PENDING_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn slots() -> &'static Mutex<Vec<ToastSlot>> {
    ACTIVE_SLOTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn monitor_work_and_scale() -> (RECT, f32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        };
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(96) as f32) / 96.0;
        (work, scale)
    }
}

fn compute_toast_size(text: &str, scale: f32) -> (i32, i32) {
    // 粗略估算字宽（CJK ~14px，ASCII ~8px），再按显示器 DPI 缩放
    let logical_text_w: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { 8.0 } else { 14.5 })
        .sum();
    let logical_w = (logical_text_w + 56.0).clamp(180.0, 520.0);
    let logical_h = 38.0_f32;
    (
        (logical_w * scale).round() as i32,
        (logical_h * scale).round() as i32,
    )
}

unsafe fn layout_all_slots() {
    let snapshot: Vec<ToastSlot> = slots()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut y_offset = 0i32;
    for slot in snapshot.iter() {
        let margin_bottom = (42.0 * slot.scale).round() as i32;
        let gap = (10.0 * slot.scale).round() as i32;
        let x = slot.work_rect.left + (slot.work_rect.right - slot.work_rect.left - slot.width) / 2;
        let y = slot.work_rect.bottom - margin_bottom - slot.height - y_offset;
        unsafe {
            let _ = SetWindowPos(
                HWND(slot.hwnd as *mut _),
                Some(HWND_TOPMOST),
                x,
                y,
                slot.width,
                slot.height,
                SWP_NOACTIVATE,
            );
        }
        y_offset += slot.height + gap;
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == TIMER_ID_CLOSE => unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ID_CLOSE);
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        },
        WM_CLOSE => unsafe {
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        },
        WM_DESTROY => {
            let raw = hwnd.0 as isize;
            {
                let mut list = slots().lock().unwrap_or_else(|e| e.into_inner());
                list.retain(|s| s.hwnd != raw);
            }
            unsafe { layout_all_slots() };
            return LRESULT(0);
        }
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let raw = hwnd.0 as isize;
            let slot_opt = slots()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|s| s.hwnd == raw)
                .cloned();

            if let Some(slot) = slot_opt {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);

                let bg_color = if slot.dark {
                    COLORREF(0x0026201C)
                } else {
                    COLORREF(0x00F8F5F3)
                };
                let fg_color = if slot.dark {
                    COLORREF(0x00F5F3F0)
                } else {
                    COLORREF(0x00201B18)
                };
                let dot_color = if slot.is_error {
                    COLORREF(0x004444EF) // BGR for #EF4444
                } else if slot.dark {
                    COLORREF(0x00FFCD60) // BGR for #60CDFF
                } else {
                    COLORREF(0x00C06700) // BGR for #0067C0
                };

                let bg_brush = CreateSolidBrush(bg_color);
                FillRect(hdc, &client, bg_brush);
                let _ = DeleteObject(bg_brush.into());

                // 左侧状态圆点
                let dot_d = (8.0 * slot.scale).round() as i32;
                let dot_x = (16.0 * slot.scale).round() as i32;
                let dot_y = (client.bottom - dot_d) / 2;
                let dot_brush = CreateSolidBrush(dot_color);
                let dot_pen = CreatePen(PS_SOLID, 1, dot_color);
                let old_b = SelectObject(hdc, dot_brush.into());
                let old_p = SelectObject(hdc, dot_pen.into());
                let _ = Ellipse(hdc, dot_x, dot_y, dot_x + dot_d, dot_y + dot_d);
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                let _ = DeleteObject(dot_brush.into());
                let _ = DeleteObject(dot_pen.into());

                let font_h = -((14.0 * slot.scale).round() as i32);
                let font_name = to_wide_null("Microsoft YaHei UI");
                let font = CreateFontW(
                    font_h,
                    0,
                    0,
                    0,
                    FW_MEDIUM.0 as i32,
                    0,
                    0,
                    0,
                    windows::Win32::Graphics::Gdi::FONT_CHARSET(1),
                    windows::Win32::Graphics::Gdi::FONT_OUTPUT_PRECISION(0),
                    windows::Win32::Graphics::Gdi::FONT_CLIP_PRECISION(0),
                    windows::Win32::Graphics::Gdi::FONT_QUALITY(5),
                    0,
                    PCWSTR(font_name.as_ptr()),
                );
                let old_font = SelectObject(hdc, font.into());
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, fg_color);

                let mut wide: Vec<u16> = slot.text.encode_utf16().collect();
                let pad_r = (14.0 * slot.scale).round() as i32;
                let mut text_rc = RECT {
                    left: dot_x + dot_d + (10.0 * slot.scale).round() as i32,
                    top: client.top,
                    right: (client.right - pad_r).max(dot_x + dot_d + 16),
                    bottom: client.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut text_rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
                SelectObject(hdc, old_font);
                let _ = DeleteObject(font.into());
            }

            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn handle_toast_request(req: ToastRequest) {
    let (work_rect, scale) = monitor_work_and_scale();
    let (w, h) = compute_toast_size(&req.text, scale);

    // 1. 同类型原地刷新文本、尺寸与关闭定时器
    let existing_hwnd = {
        let mut list = slots().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = list.iter_mut().find(|s| s.category == req.category) {
            slot.text = req.text.clone();
            slot.dark = req.dark;
            slot.is_error = req.is_error;
            slot.scale = scale;
            slot.width = w;
            slot.height = h;
            slot.work_rect = work_rect;
            Some(slot.hwnd)
        } else {
            None
        }
    };

    if let Some(raw_hwnd) = existing_hwnd {
        let hwnd = HWND(raw_hwnd as *mut _);
        unsafe {
            layout_all_slots();
            let _ = SetTimer(Some(hwnd), TIMER_ID_CLOSE, req.duration_ms, None);
            let _ = InvalidateRect(Some(hwnd), None, true);
        }
        return;
    }

    // 2. 最多同时垂直堆叠 2 条；超出时关闭最旧一条
    let evict_hwnd = {
        let mut list = slots().lock().unwrap_or_else(|e| e.into_inner());
        if list.len() >= MAX_SLOTS {
            Some(list.remove(0).hwnd)
        } else {
            None
        }
    };
    if let Some(old_raw) = evict_hwnd {
        unsafe {
            let _ = DestroyWindow(HWND(old_raw as *mut _));
        }
    }

    // 3. 创建新 Toast 窗口
    let class_name = to_wide_null("QuickTransGpuiToastV2");
    let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(toast_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide_null("QuickTrans Toast").as_ptr()),
            WS_POPUP,
            work_rect.left,
            work_rect.bottom - h - 42,
            w,
            h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }) else {
        return;
    };

    {
        let mut list = slots().lock().unwrap_or_else(|e| e.into_inner());
        list.push(ToastSlot {
            category: req.category,
            hwnd: hwnd.0 as isize,
            text: req.text,
            dark: req.dark,
            is_error: req.is_error,
            scale,
            width: w,
            height: h,
            work_rect,
        });
    }

    unsafe {
        let round: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 236, LWA_ALPHA);
        layout_all_slots();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(Some(hwnd), TIMER_ID_CLOSE, req.duration_ms, None);
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TOAST_ENQUEUE {
        loop {
            let next = queue()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            let Some(req) = next else {
                break;
            };
            unsafe { handle_toast_request(req) };
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_host_thread() {
    HOST_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("qt-toast-host".into())
            .spawn(|| unsafe {
                let class_name = to_wide_null("QuickTransGpuiToastHost");
                let hmod = GetModuleHandleW(None).unwrap_or_default();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(host_wnd_proc),
                    hInstance: hmod.into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
                let host = CreateWindowExW(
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

                if host.0.is_null() {
                    return;
                }
                *HOST_HWND.lock().unwrap_or_else(|e| e.into_inner()) = host.0 as isize;
                // 先消化线程启动前排入的请求
                let _ = PostMessageW(Some(host), WM_TOAST_ENQUEUE, WPARAM(0), LPARAM(0));

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            });
    });
}

/// 弹出分类胶囊 Toast（同类型原地刷新，不同类型最多垂直堆叠 2 条，Per-Monitor DPI 缩放）
pub fn show_toast_categorized(
    category: &str,
    message: impl Into<String>,
    seconds: f64,
    dark: bool,
    is_error: bool,
) {
    let text = message.into();
    if text.trim().is_empty() {
        return;
    }
    let min_secs = if is_error { 2.0 } else { 0.8 };
    let duration_ms = (seconds.clamp(min_secs, 5.0) * 1000.0).round() as u32;

    ensure_host_thread();
    queue()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(ToastRequest {
            category: category.to_string(),
            text,
            duration_ms,
            dark,
            is_error,
        });

    let raw = *HOST_HWND.lock().unwrap_or_else(|e| e.into_inner());
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_TOAST_ENQUEUE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// 弹出默认胶囊 Toast（点击穿透，不抢焦点）
pub fn show_toast(message: impl Into<String>, seconds: f64, dark: bool) {
    show_toast_categorized("general", message, seconds, dark, false);
}
