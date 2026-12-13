use std::io::Cursor;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use image::{ImageBuffer, ImageFormat, Rgba};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, GetDC,
    GetDIBits, InvalidateRect, PS_SOLID, Rectangle, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, IDC_ARROW, IDC_CROSS, LWA_ALPHA, LoadCursorW, MSG, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SetCursor, SetForegroundWindow,
    SetLayeredWindowAttributes, ShowWindow, TranslateMessage, WM_CANCELMODE, WM_CAPTURECHANGED,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

/// 框选结果：精确物理像素矩形（用于贴边摆放浮窗）与 PNG 字节流
pub struct CaptureResult {
    pub rect: RECT,
    pub png_bytes: Vec<u8>,
}

struct SelectorState {
    origin_x: i32,
    origin_y: i32,
    dragging: bool,
    start: POINT,
    current: POINT,
    selected: Option<RECT>,
}

static SELECTOR_STATE: Mutex<Option<SelectorState>> = Mutex::new(None);
static SELECTOR_ACTIVE: AtomicBool = AtomicBool::new(false);

struct SelectorActiveGuard;
impl Drop for SelectorActiveGuard {
    fn drop(&mut self) {
        SELECTOR_ACTIVE.store(false, Ordering::Release);
    }
}

fn restore_normal_cursor() {
    unsafe {
        if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
            SetCursor(Some(arrow));
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 捕获指定物理像素矩形为 PNG 字节流（纯 GDI BitBlt，兼容多屏混合 DPI，零主线程阻塞）
pub fn capture_rect_to_png(rect: RECT) -> Result<Vec<u8>, String> {
    let w = (rect.right - rect.left).max(0);
    let h = (rect.bottom - rect.top).max(0);
    if w < 4 || h < 4 {
        return Err("选区过小".into());
    }

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("无法获取屏幕 DC".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let hbmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, hbmp.into());

        let blit_ok = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), rect.left, rect.top, SRCCOPY)
            .is_ok();

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = if blit_ok {
            GetDIBits(
                mem_dc,
                hbmp,
                0,
                h as u32,
                Some(bgra.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);

        if lines <= 0 {
            return Err("屏幕截图失败".into());
        }

        // BGRA -> RGBA（并将 alpha 置 255，防止桌面合成透明导致黑图）
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }

        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_raw(w as u32, h as u32, bgra)
                .ok_or_else(|| "构造图像缓冲区失败".to_string())?;
        let mut cursor = Cursor::new(Vec::new());
        img.write_to(&mut cursor, ImageFormat::Png)
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
        Ok(cursor.into_inner())
    }
}

unsafe extern "system" fn selector_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                unsafe {
                    let _ = ReleaseCapture();
                    restore_normal_cursor();
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
        }
        WM_RBUTTONUP | WM_CANCELMODE => {
            unsafe {
                let _ = ReleaseCapture();
                restore_normal_cursor();
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            let was_dragging = SELECTOR_STATE
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|s| s.dragging))
                .unwrap_or(false);
            if was_dragging {
                unsafe {
                    restore_normal_cursor();
                    let _ = DestroyWindow(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            restore_normal_cursor();
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(mut guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_mut()
            {
                st.dragging = true;
                st.start = POINT { x, y };
                st.current = POINT { x, y };
            }
            unsafe {
                SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut dirty = false;
            if let Ok(mut guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_mut()
                && st.dragging
            {
                st.current = POINT { x, y };
                dirty = true;
            }
            if dirty {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Ok(mut guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_mut()
                && st.dragging
            {
                st.dragging = false;
                let left = st.start.x.min(x) + st.origin_x;
                let top = st.start.y.min(y) + st.origin_y;
                let right = st.start.x.max(x) + st.origin_x;
                let bottom = st.start.y.max(y) + st.origin_y;
                if right - left >= 6 && bottom - top >= 6 {
                    st.selected = Some(RECT {
                        left,
                        top,
                        right,
                        bottom,
                    });
                }
            }
            unsafe {
                let _ = ReleaseCapture();
                restore_normal_cursor();
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_PAINT => unsafe {
            let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
            let hdc = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            let dark_brush = CreateSolidBrush(COLORREF(0x00181410));
            FillRect(hdc, &ps.rcPaint, dark_brush);
            let _ = DeleteObject(dark_brush.into());

            if let Ok(guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_ref()
                && st.dragging
            {
                let l = st.start.x.min(st.current.x);
                let t = st.start.y.min(st.current.y);
                let r = st.start.x.max(st.current.x);
                let b = st.start.y.max(st.current.y);
                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FFCD60));
                let fill = CreateSolidBrush(COLORREF(0x00403020));
                let old_pen = SelectObject(hdc, pen.into());
                let old_brush = SelectObject(hdc, fill.into());
                let _ = Rectangle(hdc, l, t, r, b);
                SelectObject(hdc, old_pen);
                SelectObject(hdc, old_brush);
                let _ = DeleteObject(pen.into());
                let _ = DeleteObject(fill.into());
            }
            let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            return LRESULT(0);
        },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 在独立阻塞线程中弹出全虚拟桌面框选遮罩，关闭后立即还原正常光标并后台抓图编码（§6.20）
pub fn run_screen_selector_blocking() -> Option<CaptureResult> {
    if SELECTOR_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let _active_guard = SelectorActiveGuard;

    let selected_rect = unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let mut vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let mut vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 {
            vw = GetSystemMetrics(SM_CXSCREEN).max(1);
        }
        if vh <= 0 {
            vh = GetSystemMetrics(SM_CYSCREEN).max(1);
        }

        *SELECTOR_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(SelectorState {
            origin_x: vx,
            origin_y: vy,
            dragging: false,
            start: POINT::default(),
            current: POINT::default(),
            selected: None,
        });

        let class_name = to_wide_null("QuickTransGpuiScreenSelector");
        let hinstance = GetModuleHandleW(None).ok()?;
        let cursor_cross = LoadCursorW(None, IDC_CROSS).ok();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(selector_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: cursor_cross.unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide_null("QuickTrans Screen Selector").as_ptr()),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .ok()?;

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 96, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        restore_normal_cursor();

        SELECTOR_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .and_then(|st| st.selected)
    }?;

    // 稍等 35ms 确保半透明遮罩彻底退出桌面合成，再抓干净原图
    std::thread::sleep(std::time::Duration::from_millis(35));
    let png_bytes = capture_rect_to_png(selected_rect).ok()?;
    Some(CaptureResult {
        rect: selected_rect,
        png_bytes,
    })
}
