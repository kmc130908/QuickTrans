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
use crate::ui::popup::{PopupLaunch, TranslatePopup, normalize_source_text};
use crate::ui::settings::SettingsWindow;
use crate::ui::tray_menu::{
    TRAY_MAIN_WIDTH, TRAY_SHADOW_PAD, TRAY_SUB_GAP, TRAY_SUB_WIDTH, TRAY_WINDOW_MAX_HEIGHT,
    TrayMenuWindow,
};
use crate::ui::welcome::WelcomeWindow;
use crate::win_bridge::{BridgeCommand, ComponentTab, NativeEvent};

const MAX_OPEN_POPUPS: usize = 4;

struct PopupSlot {
    handle: AnyWindowHandle,
    view: Entity<TranslatePopup>,
    hwnd: isize,
    pinned: bool,
    normalized_source: String,
    seq: u64,
}

#[derive(Default)]
struct WindowRegistry {
    settings: Option<AnyWindowHandle>,
    popups: Vec<PopupSlot>,
    next_popup_seq: u64,
    tray_menu: Option<AnyWindowHandle>,
    history: Option<AnyWindowHandle>,
    components: Option<AnyWindowHandle>,
    components_view: Option<Entity<ComponentWindow>>,
    welcome: Option<AnyWindowHandle>,
}

impl WindowRegistry {
    fn all_closed(&self) -> bool {
        self.settings.is_none()
            && self.popups.is_empty()
            && self.tray_menu.is_none()
            && self.history.is_none()
            && self.components.is_none()
            && self.welcome.is_none()
    }

    fn alloc_popup_seq(&mut self) -> u64 {
        self.next_popup_seq = self.next_popup_seq.wrapping_add(1);
        self.next_popup_seq
    }

    fn prune_dead_popups(&mut self) {
        self.popups
            .retain(|s| s.hwnd == 0 || win_bridge::is_window_alive(s.hwnd));
    }

    fn unpinned_popup_count(&self) -> usize {
        self.popups.iter().filter(|s| !s.pinned).count()
    }

    fn sync_popup_bridge_state(&self) {
        win_bridge::set_unpinned_popup_count(self.unpinned_popup_count());
    }

    fn pick_evict_index(&self) -> Option<usize> {
        self.popups
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.pinned)
            .min_by_key(|(_, s)| s.seq)
            .or_else(|| {
                self.popups
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.seq)
            })
            .map(|(idx, _)| idx)
    }
}

static IDLE_TRIM_GEN: AtomicU64 = AtomicU64::new(0);
static DELAYED_OCR_GEN: AtomicU64 = AtomicU64::new(0);

fn cancel_delayed_ocr_if_active(rt: &Arc<AppRuntime>) -> bool {
    if !win_bridge::is_delayed_ocr_active() {
        return false;
    }
    DELAYED_OCR_GEN.fetch_add(1, Ordering::AcqRel);
    win_bridge::set_delayed_ocr_active(false);
    let dark = AppRuntime::style_from_config(&rt.config_snapshot()).dark;
    toast::show_toast("已取消延时截图", 1.2, dark);
    true
}

fn schedule_delayed_ocr_translate(rt: Arc<AppRuntime>, delay_secs: u64) {
    let my_gen = DELAYED_OCR_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    win_bridge::set_delayed_ocr_active(true);
    let secs = delay_secs.max(1);
    let dark = AppRuntime::style_from_config(&rt.config_snapshot()).dark;
    let tx = rt.native_tx.clone();

    rt.tokio.spawn(async move {
        for rem in (1..=secs).rev() {
            if DELAYED_OCR_GEN.load(Ordering::Acquire) != my_gen {
                return;
            }
            let (msg, show_secs) = if rem == secs {
                (
                    format!("{rem} 秒后截图，请将鼠标悬停至目标浮窗（Esc 取消）"),
                    if rem == 1 { 0.75 } else { 0.9 },
                )
            } else if rem == 1 {
                // 提前 >= 200ms 消失，确保胶囊提示本身不入镜
                ("1 秒后截图…".to_string(), 0.75)
            } else {
                (format!("{rem} 秒后截图…"), 0.9)
            };
            toast::show_toast(msg, show_secs, dark);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if DELAYED_OCR_GEN.load(Ordering::Acquire) == my_gen {
            win_bridge::set_delayed_ocr_active(false);
            let _ = tx.try_send(NativeEvent::TriggerOcrTranslate);
        }
    });
}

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
    after_update: bool,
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
            } else if a.eq_ignore_ascii_case("--after-update") {
                out.after_update = true;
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

/// 单实例互斥量保护（与原版 C# 统一使用 `Local\QuickTrans_SingleInstance`），
/// 支持在退出/更新重启竞态窗口内短暂重试等待旧实例释放互斥量。
fn acquire_single_instance_mutex(
    wait_timeout: Duration,
) -> Option<windows::Win32::Foundation::HANDLE> {
    let name: Vec<u16> = "Local\\QuickTrans_SingleInstance\0"
        .encode_utf16()
        .collect();
    let deadline = std::time::Instant::now() + wait_timeout;
    loop {
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
            if GetLastError() != windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
                return Some(handle);
            }
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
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

    let mut snap = rt.build_tray_snapshot();
    {
        let mut reg = registry.borrow_mut();
        reg.prune_dead_popups();
        snap.open_popup_count = reg.popups.len();
    }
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

fn close_popup_slot_window(slot: PopupSlot, cx: &mut App) {
    if slot.view.read(cx).is_speaking() {
        speech::stop();
    }
    let _ = cx.update_window(slot.handle, |_, window, _| {
        window.remove_window();
    });
}

fn evict_excess_popups(
    registry: &Rc<RefCell<WindowRegistry>>,
    max_keep: usize,
    cx: &mut App,
) {
    loop {
        let victim = {
            let mut reg = registry.borrow_mut();
            reg.prune_dead_popups();
            if reg.popups.len() <= max_keep {
                reg.sync_popup_bridge_state();
                None
            } else if let Some(idx) = reg.pick_evict_index() {
                let removed = reg.popups.remove(idx);
                reg.sync_popup_bridge_state();
                Some(removed)
            } else {
                None
            }
        };
        let Some(slot) = victim else {
            break;
        };
        close_popup_slot_window(slot, cx);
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

    let (normalized_source, check_dedup) = match &launch {
        PopupLaunch::TranslateText {
            source, ocr_png, ..
        } => (normalize_source_text(source), ocr_png.is_none()),
        PopupLaunch::ManualInput | PopupLaunch::VisionImage { .. } => (String::new(), false),
    };

    // 1. 同文判重（划词 Ctrl+Q / 双击 Ctrl+C）：命中已有浮窗时直接置前并触发 ~500ms 边框高亮闪烁，不关闭不重译
    if check_dedup && !normalized_source.is_empty() {
        let existing = {
            let mut reg = registry.borrow_mut();
            reg.prune_dead_popups();
            reg.popups
                .iter()
                .find(|s| s.normalized_source == normalized_source)
                .map(|s| (s.handle, s.view.clone(), s.hwnd))
        };
        if let Some((handle, view, hwnd)) = existing {
            let alive = cx
                .update_window(handle, |_, _, cx| {
                    view.update(cx, |v, cx| v.trigger_highlight_flash(cx));
                })
                .is_ok();
            if alive {
                if hwnd != 0 {
                    win_bridge::raise_popup_to_front(windows::Win32::Foundation::HWND(
                        hwnd as *mut _,
                    ));
                }
                return;
            }
            let mut reg = registry.borrow_mut();
            reg.popups.retain(|s| s.handle != handle);
            reg.sync_popup_bridge_state();
        }
    }

    let cfg = rt.config_snapshot();
    let is_manual = matches!(launch, PopupLaunch::ManualInput);
    let logical_w = (cfg.popup_width as f32).clamp(460.0, 840.0);
    let hide_src = cfg.popup_hide_source && !is_manual;
    let logical_h = if hide_src {
        (cfg.popup_result_max_height * 0.72 + 116.0).clamp(260.0, 620.0) as f32
    } else {
        ((cfg.popup_source_max_height + cfg.popup_result_max_height) * 0.72 + 148.0)
            .clamp(360.0, 720.0) as f32
    };

    // 2. pin_to_multi（钉住后多开）：存在未钉住浮窗时原地复用最近一个，已钉住浮窗保持独立不动
    if !cfg.popup_multi_mode.eq_ignore_ascii_case("auto_multi") {
        let reuse_candidate = {
            let mut reg = registry.borrow_mut();
            reg.prune_dead_popups();
            reg.popups
                .iter()
                .enumerate()
                .rev()
                .find(|(_, s)| !s.pinned)
                .map(|(idx, s)| {
                    let other_origins: Vec<(i32, i32)> = reg
                        .popups
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != idx)
                        .filter_map(|(_, o)| win_bridge::get_window_top_left(o.hwnd))
                        .collect();
                    (s.handle, s.view.clone(), other_origins)
                })
        };
        if let Some((handle, view, other_origins)) = reuse_candidate {
            let placement = win_bridge::compute_popup_placement_staggered(
                anchor_x,
                anchor_top,
                anchor_bottom,
                logical_w,
                logical_h,
                &other_origins,
            );
            let launch_for_reuse = launch.clone();
            let alive = cx
                .update_window(handle, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.reload_launch(launch_for_reuse, placement, window, cx);
                    });
                })
                .is_ok();
            if alive {
                let mut reg = registry.borrow_mut();
                let seq = reg.alloc_popup_seq();
                if let Some(slot) = reg.popups.iter_mut().find(|s| s.handle == handle) {
                    slot.normalized_source = normalized_source;
                    slot.seq = seq;
                }
                reg.sync_popup_bridge_state();
                rt.engine.set_popup_open(true);
                return;
            }
            let mut reg = registry.borrow_mut();
            reg.popups.retain(|s| s.handle != handle);
            reg.sync_popup_bridge_state();
        }
    }

    // 3. 数量上限 = 4：新开前若已达上限，淘汰最早未钉住浮窗（全钉住则淘汰最早一个）
    evict_excess_popups(&registry, MAX_OPEN_POPUPS - 1, cx);

    // 4. 计算位置微错开（与现有任一浮窗左上角距离 < 24px 时向右下顺移 (28, 28)）
    let existing_origins: Vec<(i32, i32)> = {
        let reg = registry.borrow();
        reg.popups
            .iter()
            .filter_map(|s| win_bridge::get_window_top_left(s.hwnd))
            .collect()
    };
    let placement = win_bridge::compute_popup_placement_staggered(
        anchor_x,
        anchor_top,
        anchor_bottom,
        logical_w,
        logical_h,
        &existing_origins,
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

    let optimistic_unpinned = registry.borrow().unpinned_popup_count() + 1;
    win_bridge::set_unpinned_popup_count(optimistic_unpinned);
    rt.engine.set_popup_open(true);

    let built_view: Rc<RefCell<Option<Entity<TranslatePopup>>>> = Rc::new(RefCell::new(None));
    let built_clone = built_view.clone();
    let reg = registry.clone();
    let rt_open = rt.clone();
    // 直接通过 cx.open_window 包装 Root 并显式 .bg(rgba(0x00000000))，
    // 覆盖 gpui-component RootPlugin 默认绘制的不透明 tokens.background，使桌面真正透出。
    let task = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| TranslatePopup::new(launch, placement, window, cx));
        *built_clone.borrow_mut() = Some(view.clone());
        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx).bg(rgba(0x00000000)))
    });

    cx.spawn(async move |cx| {
        match task.await {
            Ok(handle) => {
                let any_handle: AnyWindowHandle = handle.into();
                cx.update(|cx| {
                    if let Some(view) = built_view.borrow_mut().take() {
                        let hwnd = view.read(cx).popup_hwnd();
                        {
                            let mut r = reg.borrow_mut();
                            let seq = r.alloc_popup_seq();
                            r.popups.push(PopupSlot {
                                handle: any_handle,
                                view,
                                hwnd,
                                pinned: false,
                                normalized_source,
                                seq,
                            });
                            r.sync_popup_bridge_state();
                        }
                        evict_excess_popups(&reg, MAX_OPEN_POPUPS, cx);
                    } else {
                        reg.borrow().sync_popup_bridge_state();
                    }
                    let _ = cx.update_window(any_handle, |_, window, cx| {
                        window.bounds_changed(cx);
                        window.refresh();
                    });
                });
            }
            Err(_) => {
                cx.update(|_| {
                    let is_empty = {
                        let r = reg.borrow();
                        r.sync_popup_bridge_state();
                        r.popups.is_empty()
                    };
                    if is_empty {
                        on_popup_closed_side_effects(&rt_open);
                    }
                });
            }
        }
    })
    .detach();
}

/// Esc 一次性关闭全部未钉住浮窗（保留已钉住浮窗不动），仅当最后一个浮窗也关闭时才触发模型卸载
fn close_unpinned_popups(registry: &Rc<RefCell<WindowRegistry>>, rt: &Arc<AppRuntime>, cx: &mut App) {
    let (to_close, now_empty) = {
        let mut reg = registry.borrow_mut();
        reg.prune_dead_popups();
        let mut kept = Vec::with_capacity(reg.popups.len());
        let mut removed = Vec::new();
        for slot in reg.popups.drain(..) {
            if slot.pinned {
                kept.push(slot);
            } else {
                removed.push(slot);
            }
        }
        reg.popups = kept;
        reg.sync_popup_bridge_state();
        (removed, reg.popups.is_empty())
    };
    for slot in to_close {
        close_popup_slot_window(slot, cx);
    }
    if now_empty {
        on_popup_closed_side_effects(rt);
    }
}

/// 托盘右键「关闭全部浮窗 (N)」：一次性关闭所有浮窗（含已钉住的）
fn close_all_popups(registry: &Rc<RefCell<WindowRegistry>>, rt: &Arc<AppRuntime>, cx: &mut App) {
    let to_close = {
        let mut reg = registry.borrow_mut();
        let removed: Vec<PopupSlot> = std::mem::take(&mut reg.popups);
        reg.sync_popup_bridge_state();
        removed
    };
    if !to_close.is_empty() {
        speech::stop();
        for slot in to_close {
            let _ = cx.update_window(slot.handle, |_, window, _| {
                window.remove_window();
            });
        }
    }
    on_popup_closed_side_effects(rt);
}

fn on_popup_closed_side_effects(rt: &Arc<AppRuntime>) {
    rt.engine.set_popup_open(false);
    let cfg = rt.config_snapshot();
    // 关浮窗即卸载统一静默释放显存，不弹胶囊提示；若正在加载或持有活跃租约，由租约 Drop 及闲置巡检兜底补卸
    rt.engine
        .maybe_unload_on_popup_close(cfg.active_unload_policy(), cfg.prewarm_model);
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

    let Some(op_guard) = grabber::try_acquire_grab_op() else {
        return;
    };
    let grab_mode = cfg.grab_mode.clone();
    let (res_tx, res_rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let grabbed = grabber::grab_selection_guarded(&grab_mode, &op_guard);
        drop(op_guard);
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

static REPLACE_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 替换翻译（Alt+T）全链路防重入 RAII 守卫：覆盖触发 → 取词 → 异步翻译 → 回填粘贴完成。
/// 无论正常结束、提前 return、任务取消还是 panic，离开作用域必定释放。
#[derive(Debug)]
struct ReplaceInFlightGuard {
    flag: &'static std::sync::atomic::AtomicBool,
}

impl ReplaceInFlightGuard {
    fn try_acquire(flag: &'static std::sync::atomic::AtomicBool) -> Option<Self> {
        if flag
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
        {
            Some(Self { flag })
        } else {
            None
        }
    }
}

impl Drop for ReplaceInFlightGuard {
    fn drop(&mut self) {
        self.flag
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

fn try_acquire_replace_in_flight() -> Option<ReplaceInFlightGuard> {
    ReplaceInFlightGuard::try_acquire(&REPLACE_IN_FLIGHT)
}

/// 一键翻译并粘贴替换选区（Alt+T）
fn handle_trigger_replace(rt: Arc<AppRuntime>) {
    let cfg = rt.config_snapshot();
    if dnd::should_block(&cfg).is_some() {
        return;
    }
    let Some(replace_guard) = try_acquire_replace_in_flight() else {
        logger::log("Replace translate already in flight; ignoring duplicate trigger");
        return;
    };
    let Some(op_guard) = grabber::try_acquire_grab_op() else {
        return;
    };
    std::thread::spawn(move || {
        let replace_guard = replace_guard;
        let grabbed = grabber::grab_selection_guarded(&cfg.grab_mode, &op_guard);
        drop(op_guard);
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
            let _replace_guard = replace_guard;
            let cfg_now = rt_bg.config_snapshot();
            let dark = AppRuntime::style_from_config(&cfg_now).dark;
            let target = translator::resolve_target(&text, &cfg_now, None);
            let is_api = cfg_now.engine.eq_ignore_ascii_case("api");
            let _local_guard = if is_api {
                None
            } else {
                Some(rt_bg.local_infer_lock.lock().await)
            };
            let lease = rt_bg.engine.acquire_translate_lease(
                15 * 60,
                cfg_now.active_unload_policy(),
                cfg_now.prewarm_model,
            );

            let local_url = if is_api {
                String::new()
            } else {
                match rt_bg.ensure_local_engine().await {
                    Ok((u, _)) => u,
                    Err(err) => {
                        drop(lease);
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
            drop(lease);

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
    // 优先拦截 --ocr-worker 子进程模式（不创建单实例 Mutex、不初始化 GPUI，仅按需动态加载 onnxruntime.dll）
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("--ocr-worker"))
    {
        let code = crate::engine::ocr_runtime::run_cli(&raw_args);
        std::process::exit(code);
    }

    // 显式启用 PerMonitorV2 DPI 感知（与 gpui-pre 内置 manifest 双保险，确保桥接线程/原生弹窗也处于 PerMonitorV2）
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    updater::cleanup_old_exe();

    let startup_args = StartupArgs::parse(&raw_args);

    let mutex_wait = if startup_args.after_update {
        Duration::from_secs(10)
    } else {
        Duration::from_millis(600)
    };
    let _single_instance = match acquire_single_instance_mutex(mutex_wait) {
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
        if let Err(e) = runtime.update_config(|c| {
            c.ui_language = lang_owned.clone();
            c.target_language = i18n::default_target_language_for_ui(&lang_owned).into();
            c.quick_languages = i18n::default_quick_languages_for_ui(&lang_owned)
                .into_iter().collect();
        }) {
            logger::log(format!("apply --install-lang failed: {e}"));
        }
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

    // 后台闲置卸载定时器（每 2 秒检查一次，配合翻译忙租约防误杀 §6.3）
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
            cx.on_window_closed(move |cx, closed_id| {
                let mut closed_popup: Option<PopupSlot> = None;
                let mut popups_now_empty = false;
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
                    if let Some(pos) = reg
                        .popups
                        .iter()
                        .position(|s| s.handle.window_id() == closed_id)
                    {
                        let slot = reg.popups.remove(pos);
                        reg.sync_popup_bridge_state();
                        popups_now_empty = reg.popups.is_empty();
                        closed_popup = Some(slot);
                    }
                    reg.all_closed()
                };
                if let Some(slot) = closed_popup {
                    if slot.view.read(cx).is_speaking() {
                        speech::stop();
                    }
                    // 仅当最后一个浮窗也关闭时才触发静默卸载本地模型
                    if popups_now_empty {
                        on_popup_closed_side_effects(&rt_closed);
                    }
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
                        NativeEvent::TriggerDelayedOcrTranslate { delay_secs } => {
                            schedule_delayed_ocr_translate(rt_ev.clone(), delay_secs);
                        }
                        NativeEvent::TriggerOcrCopy => {
                            handle_trigger_ocr_copy(rt_ev.clone());
                        }
                        NativeEvent::TriggerReplace => {
                            handle_trigger_replace(rt_ev.clone());
                        }
                        NativeEvent::TraySwitchTextModel(name) => {
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            match rt_ev.switch_model_instant(&name, false) {
                                Ok(_) => {
                                    toast::show_toast(format!("已切换本地模型：{name}"), 1.8, dark);
                                }
                                Err(e) => {
                                    toast::show_toast_categorized(
                                        "config",
                                        format!("保存模型配置失败：{e}"),
                                        2.5,
                                        dark,
                                        true,
                                    );
                                }
                            }
                        }
                        NativeEvent::TraySwitchVisionModel(name) => {
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            match rt_ev.switch_model_instant(&name, true) {
                                Ok(_) => {
                                    toast::show_toast(format!("已切换视觉模型：{name}"), 1.8, dark);
                                }
                                Err(e) => {
                                    toast::show_toast_categorized(
                                        "config",
                                        format!("保存模型配置失败：{e}"),
                                        2.5,
                                        dark,
                                        true,
                                    );
                                }
                            }
                        }
                        NativeEvent::TraySwitchOcrModel(name) => {
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            match rt_ev.update_config(|c| {
                                c.selected_ocr_model = name.clone();
                            }) {
                                Ok(_) => {
                                    toast::show_toast(
                                        i18n::format("Str_MsgOcrUsedFmt", &[&name]),
                                        1.8,
                                        dark,
                                    );
                                }
                                Err(e) => {
                                    toast::show_toast_categorized(
                                        "config",
                                        format!("保存 OCR 配置失败：{e}"),
                                        2.5,
                                        dark,
                                        true,
                                    );
                                }
                            }
                        }
                        NativeEvent::TraySwitchApiProfile(name) => {
                            let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                            match rt_ev.update_config(|c| {
                                c.engine = "api".into();
                                c.active_profile = name.clone();
                                c.sync_active_profile_to_top_level();
                            }) {
                                Ok(_) => {
                                    rt_ev.engine.unload_background();
                                    toast::show_toast(format!("已切换在线接口：{name}"), 1.8, dark);
                                }
                                Err(e) => {
                                    toast::show_toast_categorized(
                                        "config",
                                        format!("保存在线接口失败：{e}"),
                                        2.5,
                                        dark,
                                        true,
                                    );
                                }
                            }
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
                        NativeEvent::TrayAllowFullscreenApp(proc_name, display_name) => {
                            let norm = dnd::normalize_process_name(&proc_name);
                            if !norm.is_empty() {
                                let dark = AppRuntime::style_from_config(&rt_ev.config_snapshot()).dark;
                                match rt_ev.update_config(|c| {
                                    if !c.dnd_fullscreen_whitelist.iter().any(|x| x == &norm) {
                                        c.dnd_fullscreen_whitelist.push(norm.clone());
                                    }
                                }) {
                                    Ok(_) => {
                                        let shown = if display_name.trim().is_empty() {
                                            norm
                                        } else {
                                            display_name
                                        };
                                        toast::show_toast(
                                            i18n::format("Str_MsgFullscreenAllowedFmt", &[&shown]),
                                            2.2,
                                            dark,
                                        );
                                    }
                                    Err(e) => {
                                        toast::show_toast_categorized(
                                            "config",
                                            format!("保存放行白名单失败：{e}"),
                                            2.5,
                                            dark,
                                            true,
                                        );
                                    }
                                }
                            }
                        }
                        NativeEvent::PopupPinChanged { hwnd, pinned } => {
                            let mut reg = reg_ev.borrow_mut();
                            if let Some(slot) = reg.popups.iter_mut().find(|s| s.hwnd == hwnd) {
                                slot.pinned = pinned;
                            }
                            reg.sync_popup_bridge_state();
                        }
                        NativeEvent::PopupSourceChanged {
                            hwnd,
                            normalized_source,
                        } => {
                            let mut reg = reg_ev.borrow_mut();
                            if let Some(slot) = reg.popups.iter_mut().find(|s| s.hwnd == hwnd) {
                                slot.normalized_source = normalized_source;
                            }
                        }
                        NativeEvent::PopupSpeakStarted { hwnd } => {
                            let others: Vec<Entity<TranslatePopup>> = {
                                let reg = reg_ev.borrow();
                                reg.popups
                                    .iter()
                                    .filter(|s| s.hwnd != hwnd)
                                    .map(|s| s.view.clone())
                                    .collect()
                            };
                            for view in others {
                                view.update(cx, |v, cx| v.stop_speaking_state(cx));
                            }
                        }
                        NativeEvent::CloseAllPopups => {
                            close_tray_menu_if_open(&reg_ev, cx);
                            close_all_popups(&reg_ev, &rt_ev, cx);
                        }
                        NativeEvent::EscapePressed => {
                            close_tray_menu_if_open(&reg_ev, cx);
                            let _ = cancel_delayed_ocr_if_active(&rt_ev);
                            close_unpinned_popups(&reg_ev, &rt_ev, cx);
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
    use super::{ReplaceInFlightGuard, StartupArgs};
    use std::sync::atomic::{AtomicBool, Ordering};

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
        assert!(!b.after_update);
        assert!(!b.open_settings);

        let c = StartupArgs::parse(["--after-update"]);
        assert!(c.after_update);
        assert!(!c.autostart);
    }

    #[::core::prelude::v1::test]
    fn replace_in_flight_guard_blocks_concurrent_and_releases_on_drop_panic_abort() {
        static TEST_FLAG: AtomicBool = AtomicBool::new(false);

        // 1. 正常持有期间阻止并发触发，Drop 后立即释放
        let g1 = ReplaceInFlightGuard::try_acquire(&TEST_FLAG).expect("first acquire must succeed");
        assert!(TEST_FLAG.load(Ordering::Acquire));
        assert!(
            ReplaceInFlightGuard::try_acquire(&TEST_FLAG).is_none(),
            "concurrent replace trigger must be ignored while in flight"
        );
        drop(g1);
        assert!(!TEST_FLAG.load(Ordering::Acquire));

        // 2. 持锁期间发生 panic，unwind Drop 必须释放守卫不死锁
        let res = std::panic::catch_unwind(|| {
            let _g = ReplaceInFlightGuard::try_acquire(&TEST_FLAG).expect("re-acquire after drop");
            assert!(ReplaceInFlightGuard::try_acquire(&TEST_FLAG).is_none());
            panic!("simulated replace translate panic");
        });
        assert!(res.is_err());
        assert!(!TEST_FLAG.load(Ordering::Acquire));

        // 3. 移入 tokio 异步任务并在取消/abort 后自动 Drop 释放
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let g_async =
                ReplaceInFlightGuard::try_acquire(&TEST_FLAG).expect("acquire for async task");
            let handle = tokio::spawn(async move {
                let _guard = g_async;
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            });
            tokio::task::yield_now().await;
            assert!(
                ReplaceInFlightGuard::try_acquire(&TEST_FLAG).is_none(),
                "must stay locked across async translation"
            );
            handle.abort();
            let _ = handle.await;
            assert!(
                !TEST_FLAG.load(Ordering::Acquire),
                "aborting async task must release replace guard"
            );
        });
        assert!(ReplaceInFlightGuard::try_acquire(&TEST_FLAG).is_some());
    }
}
