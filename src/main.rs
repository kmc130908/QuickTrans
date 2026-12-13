#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod engine;
mod platform;
mod state;
mod styles;
mod ui;
mod win_bridge;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::*;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

use crate::core::{history, i18n, logger, updater};
use crate::engine::{gguf, ocr, ocr_worker, translator};
use crate::platform::{autostart, clipboard, dnd, grabber, screen_selector, speech, toast};
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::AppStyleState;
use crate::ui::components::ComponentWindow;
use crate::ui::history::HistoryWindow;
use crate::ui::popup::{PopupLaunch, TranslatePopup};
use crate::ui::settings::SettingsWindow;
use crate::ui::tray_menu::{
    TRAY_MAIN_WIDTH, TRAY_SHADOW_PAD, TRAY_SUB_GAP, TRAY_SUB_WIDTH, TRAY_WINDOW_MAX_HEIGHT,
    TrayMenuWindow,
};
use crate::ui::welcome::WelcomeWindow;
use crate::win_bridge::{BridgeCommand, ComponentTab, NativeEvent};

#[derive(Default)]
struct WindowRegistry {
    settings: Option<AnyWindowHandle>,
    popup: Option<AnyWindowHandle>,
    tray_menu: Option<AnyWindowHandle>,
    history: Option<AnyWindowHandle>,
    components: Option<AnyWindowHandle>,
    components_view: Option<Entity<ComponentWindow>>,
    welcome: Option<AnyWindowHandle>,
}

impl WindowRegistry {
    fn all_closed(&self) -> bool {
        self.settings.is_none()
            && self.popup.is_none()
            && self.tray_menu.is_none()
            && self.history.is_none()
            && self.components.is_none()
            && self.welcome.is_none()
    }
}

static IDLE_TRIM_GEN: AtomicU64 = AtomicU64::new(0);

fn cancel_idle_memory_trim() {
    IDLE_TRIM_GEN.fetch_add(1, Ordering::AcqRel);
}

/// 所有窗口关闭后按配置启动单次防抖空闲内存回收（新窗口打开自动取消）
fn schedule_idle_memory_trim(rt: &Arc<AppRuntime>) {
    let trim_gen = IDLE_TRIM_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let cfg = rt.config_snapshot();
    if !cfg.idle_memory_trim_enabled {
        return;
    }
    let delay = if let Ok(raw) = std::env::var("QUICKTRANS_IDLE_TRIM_SECS")
        && let Ok(s) = raw.parse::<u64>()
    {
        if s == 0 {
            Duration::from_millis(300)
        } else {
            Duration::from_secs(s.clamp(1, 300))
        }
    } else if cfg.idle_memory_trim_seconds <= 0 {
        Duration::from_millis(300)
    } else {
        Duration::from_secs(cfg.idle_memory_trim_seconds.clamp(1, 300) as u64)
    };
    rt.tokio.handle().spawn(async move {
        tokio::time::sleep(delay).await;
        if IDLE_TRIM_GEN.load(Ordering::Acquire) == trim_gen {
            win_bridge::trim_working_set();
        }
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct StartupArgs {
    autostart: bool,
    open_settings: bool,
    open_components: bool,
    open_components_tab: Option<ComponentTab>,
    install_lang: Option<String>,
    install_components: Vec<String>,
}

impl StartupArgs {
    fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out = Self::default();
        for raw in args {
            let a = raw.as_ref().trim();
            if a.eq_ignore_ascii_case("--autostart") {
                out.autostart = true;
            } else if a.eq_ignore_ascii_case("--settings") {
                out.open_settings = true;
            } else if a.eq_ignore_ascii_case("--components")
                || a.eq_ignore_ascii_case("--components-child")
            {
                out.open_components = true;
            } else if let Some(val) = a
                .strip_prefix("--install-lang=")
                .or_else(|| a.strip_prefix("--install-lang:"))
            {
                let v = val.trim();
                if !v.is_empty() {
                    out.install_lang = Some(v.to_string());
                }
            } else if let Some(val) = a.strip_prefix("--install-components=") {
                out.open_components = true;
                out.install_components.extend(
                    val.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                );
            } else if let Some(val) = a.strip_prefix("--category=") {
                out.open_components = true;
                out.open_components_tab = ComponentTab::from_category(val);
            }
        }
        out
    }
}

/// 单实例互斥量保护（与原版 C# 统一使用 `Local\QuickTrans_SingleInstance`）
fn acquire_single_instance_mutex() -> Option<windows::Win32::Foundation::HANDLE> {
    let name: Vec<u16> = "Local\\QuickTrans_SingleInstance\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            return None;
        }
        Some(handle)
    }
}

fn bring_aux_handle_to_front(handle: AnyWindowHandle, cx: &mut App) -> bool {
    cx.update_window(handle, |_, window, _| {
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            if !win_bridge::bring_window_to_front(hwnd) {
                window.activate_window();
            }
        } else {
            window.activate_window();
        }
    })
    .is_ok()
}

fn focus_if_alive(slot: &mut Option<AnyWindowHandle>, cx: &mut App) -> bool {
    let existing = *slot;
    if let Some(handle) = existing {
        win_bridge::begin_opening_aux_window(2500);
        if bring_aux_handle_to_front(handle, cx) {
            return true;
        }
        *slot = None;
    }
    false
}

fn open_or_focus_settings(registry: Rc<RefCell<WindowRegistry>>, cx: &mut App) {
    cancel_idle_memory_trim();
    let already = {
        let mut reg = registry.borrow_mut();
        focus_if_alive(&mut reg.settings, cx)
    };
    if already {
        return;
    }

    win_bridge::begin_opening_aux_window(3000);
    let bounds = Bounds::centered(None, size(px(960.0), px(690.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(i18n::t("Str_SetWinTitle").into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(760.0), px(540.0))),
        inactive_frame_interval: None,
        focus: true,
        show: true,
        ..Default::default()
    };

    let reg = registry.clone();
    let task = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| SettingsWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = task.await {
            cx.update(|cx| {
                reg.borrow_mut().settings = Some(handle);
                let _ = bring_aux_handle_to_front(handle, cx);
            });
        }
    })
    .detach();
}

fn open_or_focus_history(registry: Rc<RefCell<WindowRegistry>>, cx: &mut App) {
    cancel_idle_memory_trim();
    let already = {
        let mut reg = registry.borrow_mut();
        focus_if_alive(&mut reg.history, cx)
    };
    if already {
        return;
    }

    win_bridge::begin_opening_aux_window(3000);
    let bounds = Bounds::centered(None, size(px(780.0), px(620.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(i18n::t("Str_HistoryTitle").into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(580.0), px(440.0))),
        inactive_frame_interval: None,
        focus: true,
        show: true,
        ..Default::default()
    };

    let reg = registry.clone();
    let task = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| HistoryWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = task.await {
            cx.update(|cx| {
                reg.borrow_mut().history = Some(handle);
                let _ = bring_aux_handle_to_front(handle, cx);
            });
        }
    })
    .detach();
}

fn open_or_focus_components(
    registry: Rc<RefCell<WindowRegistry>>,
    tab: Option<ComponentTab>,
    cx: &mut App,
) {
    cancel_idle_memory_trim();
    let (existing_handle, existing_view) = {
        let reg = registry.borrow();
        (reg.components, reg.components_view.clone())
    };
    if let Some(handle) = existing_handle {
        win_bridge::begin_opening_aux_window(2500);
        let alive = cx
            .update_window(handle, |_, window, cx| {
                if let (Some(t), Some(view)) = (tab, existing_view.as_ref()) {
                    view.update(cx, |v, cx| v.select_tab(t.index(), window, cx));
                }
                if let Some(hwnd) = win_bridge::extract_hwnd(window) {
                    if !win_bridge::bring_window_to_front(hwnd) {
                        window.activate_window();
                    }
                } else {
                    window.activate_window();
                }
            })
            .is_ok();
        if alive {
            return;
        }
        let mut reg = registry.borrow_mut();
        reg.components = None;
        reg.components_view = None;
    }

    win_bridge::begin_opening_aux_window(3000);
    let initial_tab = tab.map(|t| t.index()).unwrap_or(0);
    let bounds = Bounds::centered(None, size(px(860.0), px(640.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(i18n::t("Str_CompTitle").into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(680.0), px(480.0))),
        inactive_frame_interval: None,
        focus: true,
        show: true,
        ..Default::default()
    };

    let reg = registry.clone();
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| ComponentWindow::new(initial_tab, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, view)) = task.await {
            cx.update(|cx| {
                let mut r = reg.borrow_mut();
                r.components = Some(handle);
                r.components_view = Some(view);
                drop(r);
                let _ = bring_aux_handle_to_front(handle, cx);
            });
        }
    })
    .detach();
}

fn open_or_focus_welcome(registry: Rc<RefCell<WindowRegistry>>, cx: &mut App) {
    cancel_idle_memory_trim();
    let already = {
        let mut reg = registry.borrow_mut();
        focus_if_alive(&mut reg.welcome, cx)
    };
    if already {
        return;
    }

    win_bridge::begin_opening_aux_window(3000);
    let bounds = Bounds::centered(None, size(px(680.0), px(480.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(i18n::t("Str_WelTitle").into()),
            ..Default::default()
        }),
        is_resizable: false,
        focus: true,
        show: true,
        ..Default::default()
    };

    let reg = registry.clone();
    let task = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| WelcomeWindow::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = task.await {
            cx.update(|cx| {
                reg.borrow_mut().welcome = Some(handle);
                let _ = bring_aux_handle_to_front(handle, cx);
            });
        }
    })
    .detach();
}

fn open_tray_menu(
    registry: Rc<RefCell<WindowRegistry>>,
    rt: &Arc<AppRuntime>,
    cursor_x: i32,
    cursor_y: i32,
    cx: &mut App,
) {
    cancel_idle_memory_trim();
    if let Some(old) = registry.borrow_mut().tray_menu.take() {
        let _ = cx.update_window(old, |_, window, _| {
            window.remove_window();
        });
    }

    let snap = rt.build_tray_snapshot();
    let placement = win_bridge::compute_tray_menu_placement(
        cursor_x,
        cursor_y,
        TRAY_MAIN_WIDTH,
        TRAY_WINDOW_MAX_HEIGHT,
        TRAY_SUB_WIDTH,
        TRAY_SUB_GAP,
        TRAY_SHADOW_PAD,
    );
    let target_display_id = cx
        .displays()
        .into_iter()
        .find(|d| u64::from(d.id()) == placement.monitor_id)
        .map(|d| d.id());

    let bounds = Bounds::new(
        point(px(placement.logical_x), px(placement.logical_y)),
        size(px(placement.logical_w), px(placement.logical_h)),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: target_display_id,
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        inactive_frame_interval: None,
        window_background: WindowBackgroundAppearance::Transparent,
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };

    let reg = registry.clone();
    let task = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| TrayMenuWindow::new(snap, placement, window, cx));
        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx).bg(rgba(0x00000000)))
    });
    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            let any_handle: AnyWindowHandle = handle.into();
            cx.update(|cx| {
                reg.borrow_mut().tray_menu = Some(any_handle);
                let _ = cx.update_window(any_handle, |_, window, cx| {
                    window.bounds_changed(cx);
                    window.refresh();
                });
            });
        }
    })
    .detach();
}

fn close_tray_menu_if_open(registry: &Rc<RefCell<WindowRegistry>>, cx: &mut App) {
    if let Some(h) = registry.borrow_mut().tray_menu.take() {
        let _ = cx.update_window(h, |_, window, _| {
            window.remove_window();
        });
    }
}

fn open_popup(
    registry: Rc<RefCell<WindowRegistry>>,
    rt: &Arc<AppRuntime>,
    launch: PopupLaunch,
    anchor_x: i32,
    anchor_top: i32,
    anchor_bottom: i32,
    cx: &mut App,
) {
    cancel_idle_memory_trim();
    // 先释放 borrow_mut 再关闭旧浮窗，防止 on_window_closed 重入 panic
    let old = registry.borrow_mut().popup.take();
    if let Some(old_handle) = old {
        speech::stop();
        let _ = cx.update_window(old_handle, |_, window, _| {
            window.remove_window();
        });
    }

    let cfg = rt.config_snapshot();
    let is_manual = matches!(launch, PopupLaunch::ManualInput);
    let logical_w = (cfg.popup_width as f32).clamp(460.0, 840.0);
    let logical_h = ((cfg.popup_source_max_height + cfg.popup_result_max_height) * 0.72 + 148.0)
        .clamp(360.0, 720.0) as f32;
    let placement =
        win_bridge::compute_popup_placement(anchor_x, anchor_top, anchor_bottom, logical_w, logical_h);
    let target_display_id = cx
        .displays()
        .into_iter()
        .find(|d| u64::from(d.id()) == placement.monitor_id)
        .map(|d| d.id());

    let bounds = Bounds::new(
        point(px(placement.logical_x), px(placement.logical_y)),
        size(px(placement.logical_w), px(placement.logical_h)),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: target_display_id,
        titlebar: None,
        focus: is_manual,
        // gpui-pre-windows 在 show=true && focus=false 时直接以 SW_SHOWNOACTIVATE 调用 SetWindowPlacement，
        // 既不抢占前景焦点，又能在 Window::new 读取 content_size 前完成真实尺寸/swapchain 同步，消除首帧裁切。
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: true,
        window_min_size: Some(size(px(420.0), px(280.0))),
        is_minimizable: false,
        // 非激活态浮窗不限制为 30fps，滚动与流式更新严格跟随显示器高刷 VSync
        inactive_frame_interval: None,
        window_background: WindowBackgroundAppearance::Transparent,
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };

    win_bridge::set_popup_open_flag(true);
    rt.engine.set_popup_open(true);
    let reg = registry.clone();
    // 直接通过 cx.open_window 包装 Root 并显式 .bg(rgba(0x00000000))，
    // 覆盖 gpui-component RootPlugin 默认绘制的不透明 tokens.background，使桌面真正透出。
    let task = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| TranslatePopup::new(launch, placement, window, cx));
        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx).bg(rgba(0x00000000)))
    });

    cx.spawn(async move |cx| {
        if let Ok(handle) = task.await {
            let any_handle: AnyWindowHandle = handle.into();
            cx.update(|cx| {
                reg.borrow_mut().popup = Some(any_handle);
                let _ = cx.update_window(any_handle, |_, window, cx| {
                    window.bounds_changed(cx);
                    window.refresh();
                });
            });
        }
    })
    .detach();
}

fn close_popup_if_open(registry: &Rc<RefCell<WindowRegistry>>, rt: &Arc<AppRuntime>, cx: &mut App) {
    let handle = registry.borrow_mut().popup.take();
    if let Some(h) = handle {
        speech::stop();
        let _ = cx.update_window(h, |_, window, _| {
            window.remove_window();
        });
    }
    win_bridge::set_popup_open_flag(false);
    on_popup_closed_side_effects(rt);
}

fn on_popup_closed_side_effects(rt: &Arc<AppRuntime>) {
    rt.engine.set_popup_open(false);
    let cfg = rt.config_snapshot();
    if !cfg.prewarm_model
        && cfg.active_unload_policy().eq_ignore_ascii_case("onPopupClose")
        && rt.engine.is_ready()
        && !rt.engine.is_translate_lease_active()
    {
        let (is_vision, model_name) = rt.engine.loaded_model_toast_label();
        rt.engine.unload_background();
        if cfg.model_unload_toast_enabled {
            let dark = AppRuntime::style_from_config(&cfg).dark;
            let msg = crate::state::format_unload_toast(is_vision, &model_name, true);
            toast::show_toast(msg, cfg.model_unload_toast_seconds, dark);
        }
    }
}

/// 划词翻译主链路：免打扰检测 → 后台线程取词（UIA 800ms + 剪贴板降级）→ 有字弹译文浮窗，无字弹手动输入
fn handle_trigger_translate(
    registry: Rc<RefCell<WindowRegistry>>,
    rt: Arc<AppRuntime>,
    cursor_x: i32,
    cursor_y: i32,
    cx: &mut App,
) {
    let cfg = rt.config_snapshot();
    if dnd::should_block(&cfg).is_some() {
        return;
    }

    let grab_mode = cfg.grab_mode.clone();
    let (res_tx, res_rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let grabbed = grabber::grab_selection(&grab_mode);
        let _ = res_tx.try_send(grabbed);
    });

    cx.spawn(async move |cx| {
        if let Ok(grabbed) = res_rx.recv().await {
            cx.update(|cx| {
                let (ax, atop, abottom) = if let Some(r) = grabbed.selection_rect {
                    ((r.left + r.right) / 2, r.top, r.bottom)
                } else {
                    (cursor_x, cursor_y, cursor_y)
                };
                match grabbed.text {
                    Some(text) if !text.trim().is_empty() => {
                        open_popup(
                            registry,
                            &rt,
                            PopupLaunch::TranslateText {
                                source: text,
                                source_hwnd: grabbed.source_hwnd,
                                auto_translate: true,
                                ocr_png: None,
                            },
                            ax,
                            atop,
                            abottom,
                            cx,
                        );
                    }
                    _ => {
                        open_popup(
                            registry,
                            &rt,
                            PopupLaunch::ManualInput,
                            ax,
                            atop,
                            abottom,
                            cx,
                        );
                    }
                }
            });
        }
    })
    .detach();
}

/// 截图 OCR 翻译 / 视觉一体模型直译（Alt+S）
fn handle_trigger_ocr_translate(
    registry: Rc<RefCell<WindowRegistry>>,
    rt: Arc<AppRuntime>,
    cx: &mut App,
) {
    let cfg = rt.config_snapshot();
    if dnd::should_block(&cfg).is_some() {
        return;
    }
    let source_hwnd = win_bridge::get_foreground_hwnd();
    let (cap_tx, cap_rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let cap = screen_selector::run_screen_selector_blocking();
        let _ = cap_tx.try_send(cap);
    });

    cx.spawn(async move |cx| {
        let Ok(Some(cap)) = cap_rx.recv().await else {
            return;
        };
        let cfg_now = rt.config_snapshot();
        let ax = (cap.rect.left + cap.rect.right) / 2;
        let atop = cap.rect.top;
        let abottom = cap.rect.bottom;

        // 本地视觉一体模式接管 Alt+S：须同时校验已存在可用视觉模型与 mmproj（§6.17）
        let vision_ready = !cfg_now.engine.eq_ignore_ascii_case("api")
            && cfg_now.is_vision_work_mode()
            && gguf::resolve_selected_model(&rt.base_dir, &cfg_now)
                .is_some_and(|m| m.has_vision());
        if vision_ready {
            cx.update(|cx| {
                open_popup(
                    registry,
                    &rt,
                    PopupLaunch::VisionImage {
                        png_bytes: cap.png_bytes,
                        source_hwnd,
                    },
                    ax,
                    atop,
                    abottom,
                    cx,
                );
            });
            return;
        }

        // 纯文本 + OCR 模式：在 Tokio 后台跑系统/离线 OCR，拿到文本再开翻译浮窗
        let png_for_reocr = cap.png_bytes.clone();
        let (ocr_tx, ocr_rx) = async_channel::bounded(1);
        let rt_bg = rt.clone();
        rt.tokio.spawn(async move {
            let res = ocr::recognize_with_policy(cap.png_bytes, &rt_bg.base_dir, &cfg_now).await;
            let _ = ocr_tx.send(res).await;
        });

        if let Ok(res) = ocr_rx.recv().await {
            cx.update(|cx| match res {
                Ok(out) => {
                    open_popup(
                        registry,
                        &rt,
                        PopupLaunch::TranslateText {
                            source: out.text,
                            source_hwnd,
                            auto_translate: true,
                            ocr_png: Some(png_for_reocr),
                        },
                        ax,
                        atop,
                        abottom,
                        cx,
                    );
                }
                Err(err) => {
                    logger::log(format!("OCR translate failed: {err}"));
                    let dark = AppRuntime::style_from_config(&rt.config_snapshot()).dark;
                    toast::show_toast(format!("截图识别失败：{err}"), 2.5, dark);
                }
            });
        }
    })
    .detach();
}

/// 纯 OCR 截图复制文字（Alt+C）：不弹大浮窗，直接进剪贴板 + 极简胶囊 Toast + 记 ocr_history.json
fn handle_trigger_ocr_copy(rt: Arc<AppRuntime>) {
    let cfg = rt.config_snapshot();
    if dnd::should_block(&cfg).is_some() {
        return;
    }
    std::thread::spawn(move || {
        let Some(cap) = screen_selector::run_screen_selector_blocking() else {
            return;
        };
        let rt_bg = rt.clone();
        rt.tokio.spawn(async move {
            let cfg_now = rt_bg.config_snapshot();
            let dark = AppRuntime::style_from_config(&cfg_now).dark;
            match ocr::recognize_with_policy(cap.png_bytes, &rt_bg.base_dir, &cfg_now).await {
                Ok(out) => {
                    let text = if cfg_now.ocr_copy_join_lines {
                        translator::smart_join_lines(&out.text)
                    } else {
                        out.text
                    };
                    clipboard::suppress_for(900);
                    if clipboard::try_set_clipboard_text(&text) {
                        if cfg_now.ocr_copy_history_enabled {
                            history::add_ocr_to(
                                &rt_bg.ocr_history_path,
                                &text,
                                &out.engine_label,
                                cfg_now.history_max_items.max(1) as usize,
                            );
                        }
                        if cfg_now.ocr_copy_toast_enabled {
                            toast::show_toast(
                                format!("已复制 OCR 文字（{} 字）", text.chars().count()),
                                cfg_now.ocr_copy_toast_seconds,
                                dark,
                            );
                        }
                    } else if cfg_now.ocr_copy_toast_enabled {
                        toast::show_toast(
                            "OCR 识别成功，但写入剪贴板失败",
                            cfg_now.ocr_copy_toast_seconds,
                            dark,
                        );
                    }
                }
                Err(err) => {
                    logger::log(format!("OCR copy failed: {err}"));
                    if cfg_now.ocr_copy_toast_enabled {
                        toast::show_toast(
                            format!("OCR 失败：{err}"),
                            cfg_now.ocr_copy_toast_seconds,
                            dark,
                        );
                    }
                }
            }
        });
    });
}

/// 一键翻译并粘贴替换选区（Alt+T）
fn handle_trigger_replace(rt: Arc<AppRuntime>) {
    let cfg = rt.config_snapshot();
    if dnd::should_block(&cfg).is_some() {
        return;
    }
    std::thread::spawn(move || {
        let grabbed = grabber::grab_selection(&cfg.grab_mode);
        let Some(raw) = grabbed.text.filter(|s| !s.trim().is_empty()) else {
            return;
        };
        let text = if cfg.smart_join_lines {
            translator::smart_join_lines(&raw)
        } else {
            raw
        };
        let target_hwnd = grabbed.source_hwnd;
        let rt_bg = rt.clone();

        rt.tokio.spawn(async move {
            let cfg_now = rt_bg.config_snapshot();
            let dark = AppRuntime::style_from_config(&cfg_now).dark;
            let target = translator::resolve_target(&text, &cfg_now, None);
            rt_bg.engine.begin_translate_lease(15 * 60);

            let local_url = if cfg_now.engine.eq_ignore_ascii_case("api") {
                String::new()
            } else {
                match rt_bg.ensure_local_engine().await {
                    Ok((u, _)) => u,
                    Err(err) => {
                        rt_bg.engine.end_translate_lease();
                        toast::show_toast(format!("替换翻译失败：{err}"), 2.5, dark);
                        return;
                    }
                }
            };

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            translator::run_translate(
                text.clone(),
                cfg_now.clone(),
                local_url,
                target.clone(),
                "translate".into(),
                false,
                tx,
            )
            .await;
            rt_bg.engine.end_translate_lease();

            let mut out = String::new();
            let mut err_msg = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    translator::TranslateEvent::Chunk(s) => out.push_str(&s),
                    translator::TranslateEvent::Error(e) => err_msg = Some(e),
                    _ => {}
                }
            }
            if let Some(e) = err_msg {
                logger::log(format!("Replace translate failed: {e}"));
                toast::show_toast(format!("替换翻译失败：{e}"), 2.5, dark);
                return;
            }
            let cleaned = translator::strip_preamble(&out);
            if !cleaned.is_empty() {
                let cleaned_bg = cleaned.clone();
                let replaced = tokio::task::spawn_blocking(move || {
                    grabber::replace_selection_in_window(target_hwnd, &cleaned_bg)
                })
                .await
                .unwrap_or(false);
                if replaced {
                    if cfg_now.history_enabled {
                        let eng = rt_bg.engine_display_label(&cfg_now);
                        history::add_to(
                            &rt_bg.history_path,
                            &text,
                            &cleaned,
                            &target,
                            "replace",
                            &eng,
                            cfg_now.history_max_items.max(1) as usize,
                        );
                    }
                } else {
                    toast::show_toast("写入剪贴板失败，未替换原文", 2.0, dark);
                }
            }
        });
    });
}

fn main() {
    // 显式启用 PerMonitorV2 DPI 感知（与 gpui-pre 内置 manifest 双保险，确保桥接线程/原生弹窗也处于 PerMonitorV2）
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    updater::cleanup_old_exe();

    let startup_args = StartupArgs::parse(std::env::args().skip(1));

    let _single_instance = match acquire_single_instance_mutex() {
        Some(h) => h,
        None => {
            if !win_bridge::notify_existing_instance(startup_args.open_components) {
                let dark = crate::state::is_windows_dark_mode();
                toast::show_toast_categorized(
                    "instance",
                    "QuickTrans 已在运行（可在系统托盘点击打开）",
                    2.0,
                    dark,
                    false,
                );
                std::thread::sleep(Duration::from_millis(1200));
            }
            return;
        }
    };

    let (tx, rx) = async_channel::unbounded::<NativeEvent>();
    let runtime = match AppRuntime::try_new(tx.clone()) {
        Ok(rt) => rt,
        Err(e) => {
            logger::log(format!("Fatal: AppRuntime init failed: {e}"));
            return;
        }
    };
    logger::log(format!(
        "QuickTrans GPUI starting (pid={}, args={startup_args:?})",
        std::process::id()
    ));

    // --install-lang=<lang>：安装器首次预配置界面语言与默认目标语言
    if let Some(ref lang) = startup_args.install_lang {
        let lang_owned = lang.clone();
        runtime.update_config(|c| {
            c.ui_language = lang_owned.clone();
            c.target_language = i18n::default_target_language_for_ui(&lang_owned).into();
            c.quick_languages = i18n::default_quick_languages_for_ui(&lang_owned)
                .into_iter().collect();
        });
    }

    runtime.engine.kill_orphan_servers();

    let init_cfg = runtime.config_snapshot();
    autostart::sync(init_cfg.auto_start);

    // 启动模型预热（PrewarmModel=true 且处于本地引擎模式时后台异步拉起，纯文本+离线 OCR 模式一并预热 OCR Worker）
    if init_cfg.prewarm_model && !init_cfg.engine.eq_ignore_ascii_case("api") {
        let rt_prewarm = runtime.clone();
        let cfg_prewarm = init_cfg.clone();
        runtime.tokio.spawn(async move {
            logger::log("PrewarmModel enabled: warming up local engine in background");
            if let Err(e) = rt_prewarm.ensure_local_engine().await {
                logger::log(format!("PrewarmModel failed: {e}"));
            }
            if !cfg_prewarm.is_vision_work_mode()
                && !cfg_prewarm.ocr_engine_mode.eq_ignore_ascii_case("system")
            {
                ocr_worker::prewarm_worker(&rt_prewarm.base_dir, &cfg_prewarm).await;
            }
        });
    }

    let initial_tray = runtime.build_tray_snapshot();
    let cmd_tx = win_bridge::start_native_bridge(
        tx.clone(),
        BridgeCommand::ReloadHotkeys {
            translate: init_cfg.hotkey.clone(),
            ocr: init_cfg.ocr_hotkey.clone(),
            ocr_copy: init_cfg.ocr_copy_hotkey.clone(),
            replace: init_cfg.replace_hotkey.clone(),
            double_ctrl_c: init_cfg.double_ctrl_c_enabled,
        },
        initial_tray,
    );
    runtime.set_bridge_cmd_tx(cmd_tx);

    // 后台闲置卸载定时器（每 15 秒检查一次，配合翻译忙租约防误杀 §6.3）
    let rt_idle = runtime.clone();
    runtime.tokio.spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        loop {
            interval.tick().await;
            rt_idle.check_idle_unload_tick();
        }
    });

    let rt_app = runtime.clone();
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(GlobalRuntime(rt_app.clone()));

            let cfg = rt_app.config_snapshot();
            let init_style = AppRuntime::style_from_config(&cfg);
            let init_preset = init_style.preset;
            let init_dark = init_style.dark;
            cx.set_global(init_style);
            AppStyleState::apply_to_gpui_theme(init_preset, init_dark, cx);

            let registry = Rc::new(RefCell::new(WindowRegistry::default()));

            // 监听窗口关闭：同步清理句柄、释放浮窗状态、触发按需卸载与 60s 防抖空闲内存回收
            let reg_closed = registry.clone();
            let rt_closed = rt_app.clone();
            cx.on_window_closed(move |_cx, closed_id| {
                let mut popup_was_closed = false;
                let all_closed = {
                    let mut reg = reg_closed.borrow_mut();
                    if reg.settings.is_some_and(|h| h.window_id() == closed_id) {
                        reg.settings = None;
                    }
                    if reg.history.is_some_and(|h| h.window_id() == closed_id) {
                        reg.history = None;
                    }
                    if reg.components.is_some_and(|h| h.window_id() == closed_id) {
                        reg.components = None;
                        reg.components_view = None;
                    }
                    if reg.welcome.is_some_and(|h| h.window_id() == closed_id) {
                        reg.welcome = None;
                    }
                    if reg.tray_menu.is_some_and(|h| h.window_id() == closed_id) {
                        reg.tray_menu = None;
                    }
                    if reg.popup.is_some_and(|h| h.window_id() == closed_id) {
                        reg.popup = None;
                        win_bridge::set_popup_open_flag(false);
                        popup_was_closed = true;
                    }
                    reg.all_closed()
                };
                if popup_was_closed {
                    speech::stop();
                    on_popup_closed_side_effects(&rt_closed);
                }
                if all_closed {
                    schedule_idle_memory_trim(&rt_closed);
                }
            })
            .detach();

            // 监听来自 Win32 托盘 / 4 组热键 / 双击 Ctrl+C / Esc 钩子的事件
            let reg_ev = registry.clone();
            let rt_ev = rt_app.clone();
            cx.spawn(async move |cx| {
                while let Ok(event) = rx.recv().await {
                    cx.update(|cx| match event {
                        NativeEvent::OpenSettings => {
                            open_or_focus_settings(reg_ev.clone(), cx);
                        }
                        NativeEvent::OpenHistory => {
                            open_or_focus_history(reg_ev.clone(), cx);
                        }
                        NativeEvent::OpenComponents(tab) => {
                            open_or_focus_components(reg_ev.clone(), tab, cx);
                        }
                        NativeEvent::OpenWelcome => {
                            open_or_focus_welcome(reg_ev.clone(), cx);
                        }
                        NativeEvent::OpenManualInput => {
                            let (x, y) = win_bridge::get_cursor_pos();
                            open_popup(reg_ev.clone(), &rt_ev, PopupLaunch::ManualInput, x, y, y, cx);
                        }
                        NativeEvent::OpenTrayMenu { cursor_x, cursor_y } => {
                            open_tray_menu(reg_ev.clone(), &rt_ev, cursor_x, cursor_y, cx);
                        }
                        NativeEvent::TriggerTranslate { cursor_x, cursor_y } => {
                            handle_trigger_translate(
                                reg_ev.clone(),
                                rt_ev.clone(),
                                cursor_x,
                                cursor_y,
                                cx,
                            );
                        }
                        NativeEvent::TriggerDoubleCopy {
                            text,
                            source_hwnd,
                            cursor_x,
                            cursor_y,
                        } => {
                            let cfg = rt_ev.config_snapshot();
                            if dnd::should_block(&cfg).is_none() {
                                open_popup(
                                    reg_ev.clone(),
                                    &rt_ev,
                                    PopupLaunch::TranslateText {
                                        source: text,
                                        source_hwnd,
                                        auto_translate: true,
                                        ocr_png: None,
                                    },
                                    cursor_x,
                                    cursor_y,
                                    cursor_y,
                                    cx,
                                );
                            }
                        }
                        NativeEvent::TriggerOcrTranslate => {
                            handle_trigger_ocr_translate(reg_ev.clone(), rt_ev.clone(), cx);
                        }
                        NativeEvent::TriggerOcrCopy => {
                            handle_trigger_ocr_copy(rt_ev.clone());
                        }
                        NativeEvent::TriggerReplace => {
                            handle_trigger_replace(rt_ev.clone());
                        }
                        NativeEvent::TraySwitchTextModel(name) => {
                            rt_ev.switch_model_instant(&name, false);
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            toast::show_toast(format!("已切换本地模型：{name}"), 1.8, dark);
                        }
                        NativeEvent::TraySwitchVisionModel(name) => {
                            rt_ev.switch_model_instant(&name, true);
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            toast::show_toast(format!("已切换视觉模型：{name}"), 1.8, dark);
                        }
                        NativeEvent::TraySwitchOcrModel(name) => {
                            let cfg = rt_ev.update_config(|c| {
                                c.selected_ocr_model = name.clone();
                            });
                            let dark = AppRuntime::style_from_config(&cfg).dark;
                            toast::show_toast(
                                i18n::format("Str_MsgOcrUsedFmt", &[&name]),
                                1.8,
                                dark,
                            );
                        }
                        NativeEvent::TraySwitchApiProfile(name) => {
                            rt_ev.engine.unload_background();
                            let cfg = rt_ev.update_config(|c| {
                                c.engine = "api".into();
                                c.active_profile = name.clone();
                                c.sync_active_profile_to_top_level();
                            });
                            let dark = AppRuntime::style_from_config(&cfg).dark;
                            toast::show_toast(format!("已切换在线接口：{name}"), 1.8, dark);
                        }
                        NativeEvent::TrayCheckUpdate => {
                            let rt_u = rt_ev.clone();
                            let tx_u = rt_u.native_tx.clone();
                            let dark = AppRuntime::style_from_config(&rt_u.config_snapshot()).dark;
                            toast::show_toast(i18n::t("Str_TrayChecking"), 1.5, dark);
                            rt_u.tokio.spawn(async move {
                                match crate::core::updater::check_for_update().await {
                                    Ok(Some(info)) => {
                                        toast::show_toast(
                                            format!("发现新版本 v{}，请在设置页「关于与更新」下载", info.version),
                                            3.0,
                                            dark,
                                        );
                                        let _ = tx_u.try_send(NativeEvent::OpenSettings);
                                    }
                                    Ok(None) => {
                                        toast::show_toast("当前已是最新版本", 2.0, dark);
                                    }
                                    Err(e) => {
                                        toast::show_toast_categorized("update", e, 2.5, dark, true);
                                    }
                                }
                            });
                        }
                        NativeEvent::TrayApplyUpdate => {
                            if crate::core::updater::apply_and_restart(&rt_ev.base_dir) {
                                let _ = rt_ev.native_tx.try_send(NativeEvent::QuitApp);
                            } else {
                                let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                                toast::show_toast_categorized(
                                    "update",
                                    "未找到待应用的更新包",
                                    2.5,
                                    dark,
                                    true,
                                );
                            }
                        }
                        NativeEvent::EscapePressed => {
                            close_tray_menu_if_open(&reg_ev, cx);
                            close_popup_if_open(&reg_ev, &rt_ev, cx);
                        }
                        NativeEvent::QuitApp => {
                            logger::log("QuitApp requested: shutting down engine, OCR worker, and Win32 bridge");
                            speech::stop();
                            rt_ev.engine.unload();
                            rt_ev.tokio.block_on(async {
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(2),
                                    crate::engine::ocr_worker::shutdown_worker(),
                                )
                                .await;
                            });
                            win_bridge::shutdown_native_bridge();
                            cx.quit();
                        }
                    });
                }
            })
            .detach();

            // 启动开窗策略：--settings 直开设置页；--components/--install-components 开下载中心；
            // --autostart 静默驻留托盘；首次运行弹引导；常规启动按配置开设置页
            if startup_args.open_settings {
                open_or_focus_settings(registry.clone(), cx);
            } else if startup_args.open_components {
                open_or_focus_components(registry.clone(), startup_args.open_components_tab, cx);
                if !startup_args.install_components.is_empty() {
                    let src = cfg.download_source.clone();
                    for id in &startup_args.install_components {
                        rt_app
                            .downloader
                            .start_or_resume(id, &src, rt_app.tokio.handle());
                    }
                }
            } else if !startup_args.autostart && !autostart::is_autostart_launch() {
                if !cfg.welcome_shown {
                    open_or_focus_welcome(registry.clone(), cx);
                } else if cfg.show_settings_on_startup {
                    open_or_focus_settings(registry.clone(), cx);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::StartupArgs;

    #[::core::prelude::v1::test]
    fn startup_args_parse_all_cli_flags() {
        let a = StartupArgs::parse([
            "--settings",
            "--install-lang=en",
            "--install-components=ocr-engine,ocr-ppocrv5-mobile",
        ]);
        assert!(!a.autostart);
        assert!(a.open_settings);
        assert!(a.open_components);
        assert_eq!(a.install_lang.as_deref(), Some("en"));
        assert_eq!(
            a.install_components,
            vec!["ocr-engine".to_string(), "ocr-ppocrv5-mobile".to_string()]
        );

        let b = StartupArgs::parse(["--autostart"]);
        assert!(b.autostart);
        assert!(!b.open_settings);
    }
}
