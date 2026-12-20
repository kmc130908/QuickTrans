use std::ffi::c_void;
use std::io::Cursor;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use image::{ImageBuffer, ImageFormat, Rgba};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
    DIB_RGB_COLORS, DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FW_SEMIBOLD,
    FillRect, GetDC, GetTextExtentPoint32W, HBITMAP, HDC, HFONT, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, IDC_ARROW, IDC_CROSS, LoadCursorW, MSG, PostQuitMessage, RegisterClassW,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOW, SetCursor, SetForegroundWindow, ShowWindow, TranslateMessage,
    WM_ACTIVATE, WM_CANCELMODE, WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::PCWSTR;

/// 框选结果：精确物理像素矩形（用于贴边摆放浮窗）与 PNG 字节流
pub struct CaptureResult {
    pub rect: RECT,
    pub png_bytes: Vec<u8>,
}

/// 冻结快照 + 暗化副本 + 双缓冲画布（严格在框选线程创建与释放）
struct GdiBuffers {
    width: i32,
    height: i32,
    snap_dc: HDC,
    snap_bmp: HBITMAP,
    snap_old: HGDIOBJ,
    snap_bits: *mut u8,
    dim_dc: HDC,
    dim_bmp: HBITMAP,
    dim_old: HGDIOBJ,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_old: HGDIOBJ,
    label_font: HFONT,
}

// 仅在单次框选阻塞线程的创建、消息循环与清理阶段访问，不存在跨线程并发使用
unsafe impl Send for GdiBuffers {}

impl GdiBuffers {
    fn capture_virtual_screen(vx: i32, vy: i32, vw: i32, vh: i32) -> Option<Self> {
        if vw <= 0 || vh <= 0 {
            return None;
        }
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return None;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: vw,
                    biHeight: -vh, // top-down 32bpp BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let snap_dc = CreateCompatibleDC(Some(screen_dc));
            let mut snap_ptr: *mut c_void = std::ptr::null_mut();
            let snap_bmp = match CreateDIBSection(
                Some(snap_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut snap_ptr,
                None,
                0,
            ) {
                Ok(b) if !b.is_invalid() && !snap_ptr.is_null() => b,
                _ => {
                    let _ = DeleteDC(snap_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return None;
                }
            };
            let snap_old = SelectObject(snap_dc, snap_bmp.into());

            if BitBlt(snap_dc, 0, 0, vw, vh, Some(screen_dc), vx, vy, SRCCOPY).is_err() {
                SelectObject(snap_dc, snap_old);
                let _ = DeleteObject(snap_bmp.into());
                let _ = DeleteDC(snap_dc);
                let _ = ReleaseDC(None, screen_dc);
                return None;
            }

            // 基于原始快照生成压暗 ~45%（保留 55% 亮度）的暗幕副本
            let dim_dc = CreateCompatibleDC(Some(screen_dc));
            let mut dim_ptr: *mut c_void = std::ptr::null_mut();
            let dim_bmp = match CreateDIBSection(
                Some(dim_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut dim_ptr,
                None,
                0,
            ) {
                Ok(b) if !b.is_invalid() && !dim_ptr.is_null() => b,
                _ => {
                    let _ = DeleteDC(dim_dc);
                    SelectObject(snap_dc, snap_old);
                    let _ = DeleteObject(snap_bmp.into());
                    let _ = DeleteDC(snap_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return None;
                }
            };
            let dim_old = SelectObject(dim_dc, dim_bmp.into());

            let byte_len = (vw as usize).saturating_mul(vh as usize).saturating_mul(4);
            let snap_slice = std::slice::from_raw_parts(snap_ptr as *const u8, byte_len);
            let dim_slice = std::slice::from_raw_parts_mut(dim_ptr as *mut u8, byte_len);
            for (src_px, dst_px) in snap_slice
                .as_chunks::<4>().0.iter()
                .zip(dim_slice.chunks_exact_mut(4))
            {
                dst_px[0] = ((src_px[0] as u16 * 140) >> 8) as u8;
                dst_px[1] = ((src_px[1] as u16 * 140) >> 8) as u8;
                dst_px[2] = ((src_px[2] as u16 * 140) >> 8) as u8;
                dst_px[3] = 255;
            }

            // 同尺寸双缓冲 DC，消除拖拽重绘闪烁
            let back_dc = CreateCompatibleDC(Some(screen_dc));
            let back_bmp = CreateCompatibleBitmap(screen_dc, vw, vh);
            if back_dc.is_invalid() || back_bmp.is_invalid() {
                if !back_bmp.is_invalid() {
                    let _ = DeleteObject(back_bmp.into());
                }
                if !back_dc.is_invalid() {
                    let _ = DeleteDC(back_dc);
                }
                SelectObject(dim_dc, dim_old);
                let _ = DeleteObject(dim_bmp.into());
                let _ = DeleteDC(dim_dc);
                SelectObject(snap_dc, snap_old);
                let _ = DeleteObject(snap_bmp.into());
                let _ = DeleteDC(snap_dc);
                let _ = ReleaseDC(None, screen_dc);
                return None;
            }
            let back_old = SelectObject(back_dc, back_bmp.into());
            let _ = ReleaseDC(None, screen_dc);

            let font_name = to_wide_null("Segoe UI");
            let label_font = CreateFontW(
                -13,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                FONT_CHARSET(0),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(font_name.as_ptr()),
            );

            Some(Self {
                width: vw,
                height: vh,
                snap_dc,
                snap_bmp,
                snap_old,
                snap_bits: snap_ptr as *mut u8,
                dim_dc,
                dim_bmp,
                dim_old,
                back_dc,
                back_bmp,
                back_old,
                label_font,
            })
        }
    }

    /// 直接从冻结原图内存裁剪 `(local_l, local_t, local_r, local_b)` 并编码为 PNG（完整保留下拉菜单与悬浮提示）
    fn encode_local_rect_to_png(&self, l: i32, t: i32, r: i32, b: i32) -> Result<Vec<u8>, String> {
        let cl = l.clamp(0, self.width);
        let ct = t.clamp(0, self.height);
        let cr = r.clamp(cl, self.width);
        let cb = b.clamp(ct, self.height);
        let w = (cr - cl) as usize;
        let h = (cb - ct) as usize;
        if w < 4 || h < 4 {
            return Err("选区过小".into());
        }

        let stride = (self.width as usize) * 4;
        let total_bytes = stride * (self.height as usize);
        let src_all = unsafe { std::slice::from_raw_parts(self.snap_bits, total_bytes) };

        let mut rgba = vec![0u8; w * h * 4];
        for row in 0..h {
            let src_off = (ct as usize + row) * stride + (cl as usize) * 4;
            let dst_off = row * w * 4;
            let src_row = &src_all[src_off..src_off + w * 4];
            let dst_row = &mut rgba[dst_off..dst_off + w * 4];
            for (sp, dp) in src_row.as_chunks::<4>().0.iter().zip(dst_row.chunks_exact_mut(4)) {
                dp[0] = sp[2]; // R
                dp[1] = sp[1]; // G
                dp[2] = sp[0]; // B
                dp[3] = 255;
            }
        }

        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_raw(w as u32, h as u32, rgba)
                .ok_or_else(|| "构造图像缓冲区失败".to_string())?;
        let mut cursor = Cursor::new(Vec::new());
        img.write_to(&mut cursor, ImageFormat::Png)
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
        Ok(cursor.into_inner())
    }
}

impl Drop for GdiBuffers {
    fn drop(&mut self) {
        unsafe {
            if !self.label_font.is_invalid() {
                let _ = DeleteObject(self.label_font.into());
            }
            if !self.back_dc.is_invalid() {
                SelectObject(self.back_dc, self.back_old);
                if !self.back_bmp.is_invalid() {
                    let _ = DeleteObject(self.back_bmp.into());
                }
                let _ = DeleteDC(self.back_dc);
            }
            if !self.dim_dc.is_invalid() {
                SelectObject(self.dim_dc, self.dim_old);
                if !self.dim_bmp.is_invalid() {
                    let _ = DeleteObject(self.dim_bmp.into());
                }
                let _ = DeleteDC(self.dim_dc);
            }
            if !self.snap_dc.is_invalid() {
                SelectObject(self.snap_dc, self.snap_old);
                if !self.snap_bmp.is_invalid() {
                    let _ = DeleteObject(self.snap_bmp.into());
                }
                let _ = DeleteDC(self.snap_dc);
            }
        }
    }
}

struct SelectorState {
    origin_x: i32,
    origin_y: i32,
    dragging: bool,
    start: POINT,
    current: POINT,
    selected_local: Option<RECT>,
    buffers: GdiBuffers,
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

unsafe fn draw_frame_bars(hdc: HDC, l: i32, t: i32, r: i32, b: i32, thickness: i32, color: COLORREF) {
    let brush = unsafe { CreateSolidBrush(color) };
    let top = RECT {
        left: l,
        top: t,
        right: r,
        bottom: (t + thickness).min(b),
    };
    let bottom = RECT {
        left: l,
        top: (b - thickness).max(t),
        right: r,
        bottom: b,
    };
    let left = RECT {
        left: l,
        top: t,
        right: (l + thickness).min(r),
        bottom: b,
    };
    let right = RECT {
        left: (r - thickness).max(l),
        top: t,
        right: r,
        bottom: b,
    };
    unsafe {
        FillRect(hdc, &top, brush);
        FillRect(hdc, &bottom, brush);
        FillRect(hdc, &left, brush);
        FillRect(hdc, &right, brush);
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn draw_size_pill(hdc: HDC, font: HFONT, l: i32, t: i32, w: i32, h: i32, vw: i32, vh: i32) {
    let text = format!("{w} × {h}");
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let old_font = if !font.is_invalid() {
            Some(SelectObject(hdc, font.into()))
        } else {
            None
        };
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
        let pill_w = (sz.cx + 14).max(58);
        let pill_h = (sz.cy + 6).max(22);

        let mut px = l;
        let mut py = t - pill_h - 6;
        if py < 4 {
            // 靠近屏幕顶边时自动翻到框内左上角
            px = l + 6;
            py = t + 6;
        }
        px = px.clamp(4, (vw - pill_w - 4).max(4));
        py = py.clamp(4, (vh - pill_h - 4).max(4));

        let pill_rc = RECT {
            left: px,
            top: py,
            right: px + pill_w,
            bottom: py + pill_h,
        };
        let bg_brush = CreateSolidBrush(COLORREF(0x0024211E));
        FillRect(hdc, &pill_rc, bg_brush);
        let _ = DeleteObject(bg_brush.into());

        draw_frame_bars(
            hdc,
            pill_rc.left,
            pill_rc.top,
            pill_rc.right,
            pill_rc.bottom,
            1,
            COLORREF(0x0058524C),
        );

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
        let mut text_rc = pill_rc;
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut text_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );

        if let Some(of) = old_font {
            SelectObject(hdc, of);
        }
    }
}

unsafe extern "system" fn selector_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            // 禁止默认背景擦除，避免出现白闪
            return LRESULT(1);
        }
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
        WM_RBUTTONUP | WM_CANCELMODE | WM_KILLFOCUS => {
            unsafe {
                let _ = ReleaseCapture();
                restore_normal_cursor();
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            // WA_INACTIVE (0)：被 Alt+Tab / Win 等切走焦点时安全取消并销毁全屏置顶蒙层，防止困死桌面
            if (wparam.0 & 0xFFFF) == 0 {
                unsafe {
                    let _ = ReleaseCapture();
                    restore_normal_cursor();
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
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
            let mut was_dragging = false;
            if let Ok(mut guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_mut()
                && st.dragging
            {
                was_dragging = true;
                st.dragging = false;
                let left = st.start.x.min(x).clamp(0, st.buffers.width);
                let top = st.start.y.min(y).clamp(0, st.buffers.height);
                let right = st.start.x.max(x).clamp(0, st.buffers.width);
                let bottom = st.start.y.max(y).clamp(0, st.buffers.height);
                if right - left >= 6 && bottom - top >= 6 {
                    st.selected_local = Some(RECT {
                        left,
                        top,
                        right,
                        bottom,
                    });
                }
            }
            // 仅在真正处于拖拽态时才结束框选销毁窗口；忽略未开始拖拽时的杂散抬起
            if was_dragging {
                unsafe {
                    let _ = ReleaseCapture();
                    restore_normal_cursor();
                    let _ = DestroyWindow(hwnd);
                }
            }
            return LRESULT(0);
        }
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            if let Ok(guard) = SELECTOR_STATE.lock()
                && let Some(st) = guard.as_ref()
            {
                let buf = &st.buffers;
                let vw = buf.width;
                let vh = buf.height;

                // 1. 先铺整屏压暗底图到双缓冲
                let _ = BitBlt(buf.back_dc, 0, 0, vw, vh, Some(buf.dim_dc), 0, 0, SRCCOPY);

                // 2. 拖拽中：挖空选区贴回 100% 原始亮图 + 绘制双层高对比边框 + 实时像素尺寸标签
                if st.dragging {
                    let l = st.start.x.min(st.current.x).clamp(0, vw);
                    let t = st.start.y.min(st.current.y).clamp(0, vh);
                    let r = st.start.x.max(st.current.x).clamp(0, vw);
                    let b = st.start.y.max(st.current.y).clamp(0, vh);
                    let rw = r - l;
                    let rh = b - t;
                    if rw >= 2 && rh >= 2 {
                        let _ = BitBlt(buf.back_dc, l, t, rw, rh, Some(buf.snap_dc), l, t, SRCCOPY);

                        // 外层 1px 纯白描边（确保在深色背景下同样锐利）
                        draw_frame_bars(
                            buf.back_dc,
                            (l - 1).max(0),
                            (t - 1).max(0),
                            (r + 1).min(vw),
                            (b + 1).min(vh),
                            1,
                            COLORREF(0x00FFFFFF),
                        );
                        // 内层 2px 高饱和亮蓝 #0088FF（COLORREF 为 BGR: 0x00FF8800）
                        draw_frame_bars(buf.back_dc, l, t, r, b, 2, COLORREF(0x00FF8800));
                        // 紧凑实时宽高标签
                        draw_size_pill(buf.back_dc, buf.label_font, l, t, rw, rh, vw, vh);
                    }
                }

                // 3. 一次性贴到屏幕 DC，零闪烁
                let pw = (ps.rcPaint.right - ps.rcPaint.left).max(0);
                let ph = (ps.rcPaint.bottom - ps.rcPaint.top).max(0);
                if pw > 0 && ph > 0 {
                    let _ = BitBlt(
                        hdc,
                        ps.rcPaint.left,
                        ps.rcPaint.top,
                        pw,
                        ph,
                        Some(buf.back_dc),
                        ps.rcPaint.left,
                        ps.rcPaint.top,
                        SRCCOPY,
                    );
                } else {
                    let _ = BitBlt(hdc, 0, 0, vw, vh, Some(buf.back_dc), 0, 0, SRCCOPY);
                }
            }

            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 在独立阻塞线程中抓取虚拟全屏冻结快照并弹出双缓冲挖空框选层，结束后直接从冻结快照裁剪 PNG（§6.20）
pub fn run_screen_selector_blocking() -> Option<CaptureResult> {
    if SELECTOR_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let _active_guard = SelectorActiveGuard;

    let (vx, vy, vw, vh) = unsafe {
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
        (vx, vy, vw, vh)
    };

    // 1. 弹出选框前先冻结整块虚拟桌面（完整定格下拉菜单、Tooltip 与悬停状态）
    let buffers = GdiBuffers::capture_virtual_screen(vx, vy, vw, vh)?;

    *SELECTOR_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(SelectorState {
        origin_x: vx,
        origin_y: vy,
        dragging: false,
        start: POINT::default(),
        current: POINT::default(),
        selected_local: None,
        buffers,
    });

    unsafe {
        let class_name = to_wide_null("QuickTransGpuiScreenSelector");
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => {
                let _ = SELECTOR_STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
                return None;
            }
        };
        let cursor_cross = LoadCursorW(None, IDC_CROSS).ok();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(selector_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: cursor_cross.unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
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
        ) {
            Ok(h) => h,
            Err(_) => {
                let _ = SELECTOR_STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
                return None;
            }
        };

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        restore_normal_cursor();
    }

    // 2. 从冻结快照直接裁剪并编码 PNG；随后 state Drop 自动释放全部 GDI 句柄
    let state = SELECTOR_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()?;
    let local = state.selected_local?;
    let png_bytes = state
        .buffers
        .encode_local_rect_to_png(local.left, local.top, local.right, local.bottom)
        .ok()?;
    let global_rect = RECT {
        left: local.left + state.origin_x,
        top: local.top + state.origin_y,
        right: local.right + state.origin_x,
        bottom: local.bottom + state.origin_y,
    };
    Some(CaptureResult {
        rect: global_rect,
        png_bytes,
    })
}
