use std::sync::Arc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::config::{POPUP_OPACITY_MAX, POPUP_OPACITY_MIN};
use crate::core::i18n;
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::{AppStyleState, Palette};
use crate::ui::motion;
use crate::win_bridge::{self, NativeEvent, TrayMenuPlacement, TrayMenuSnapshot};

pub const TRAY_MAIN_WIDTH: f32 = 258.0;
#[allow(dead_code)]
pub const TRAY_MAIN_HEIGHT: f32 = 368.0;
pub const TRAY_WINDOW_MAX_HEIGHT: f32 = 480.0;
pub const TRAY_SUB_WIDTH: f32 = 282.0;
pub const TRAY_SUB_GAP: f32 = 6.0;
pub const TRAY_SHADOW_PAD: f32 = 10.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActiveSubmenu {
    ModelOrApi,
    OcrModels,
}

/// GPUI 轻量自绘系统托盘右键菜单窗口（无边框、跟随皮肤/深浅主题/透明度、多屏与任务栏避让、失焦/Esc/点击即销毁）
pub struct TrayMenuWindow {
    rt: Arc<AppRuntime>,
    snap: TrayMenuSnapshot,
    placement: TrayMenuPlacement,
    active_sub: Option<ActiveSubmenu>,
    sub_anim_gen: u64,
    focus_handle: FocusHandle,
    menu_hwnd: isize,
    closing: bool,
}

impl TrayMenuWindow {
    pub fn new(
        snap: TrayMenuSnapshot,
        placement: TrayMenuPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        let focus_handle = cx.focus_handle();
        let menu_hwnd = if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_tray_menu_window_rect(hwnd, placement);
            hwnd.0 as isize
        } else {
            0
        };
        window.focus(&focus_handle, cx);

        let this = Self {
            rt,
            snap,
            placement,
            active_sub: None,
            sub_anim_gen: 0,
            focus_handle,
            menu_hwnd,
            closing: false,
        };
        this.start_blur_dismiss_guard(window, cx);
        this
    }

    /// 监听窗口失焦：托盘菜单失去前台焦点后立即销毁，不残留后台窗口与内存
    fn start_blur_dismiss_guard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let win_handle = window.window_handle();
        let menu_hwnd = self.menu_hwnd;
        cx.spawn(async move |this, cx| {
            let mut seen_foreground = false;
            let mut elapsed_ms: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(75))
                    .await;
                elapsed_ms += 75;

                let fg = win_bridge::get_foreground_hwnd();
                if menu_hwnd != 0 && fg == menu_hwnd {
                    seen_foreground = true;
                    continue;
                }

                // 刚弹出时留出短暂的焦点切换窗口（Win32 任务栏交接前景），
                // 一旦曾获得焦点后失焦、或 450ms 后前景已切到其他窗口则立即销毁
                let should_close = seen_foreground || (elapsed_ms >= 450 && fg != menu_hwnd);
                if should_close {
                    let _ = this.update(cx, |view, _| {
                        view.closing = true;
                    });
                    let _ = cx.update_window(win_handle, |_, window, _| {
                        window.remove_window();
                    });
                    break;
                }
            }
        })
        .detach();
    }

    fn dismiss(&mut self, window: &mut Window) {
        if !self.closing {
            self.closing = true;
            window.remove_window();
        }
    }

    fn dispatch_and_close(&mut self, event: NativeEvent, window: &mut Window) {
        self.dismiss(window);
        let _ = self.rt.native_tx.try_send(event);
    }

    fn set_submenu(&mut self, next: Option<ActiveSubmenu>, cx: &mut Context<Self>) {
        if self.active_sub != next {
            self.active_sub = next;
            if next.is_some() {
                self.sub_anim_gen = self.sub_anim_gen.wrapping_add(1);
            }
            cx.notify();
        }
    }

    fn menu_surface_bg(opacity: f32, pal: &Palette) -> Hsla {
        let alpha = opacity.clamp(POPUP_OPACITY_MIN as f32, POPUP_OPACITY_MAX as f32);
        let mut bg = pal.card_bg;
        bg.a = if alpha >= 0.995 {
            1.0
        } else {
            alpha.clamp(0.55, 0.98)
        };
        bg
    }

    fn render_divider(pal: &Palette) -> AnyElement {
        div()
            .my_1()
            .mx_2()
            .h(px(1.0))
            .bg(pal.divider)
            .into_any_element()
    }

    fn render_action_row(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        shortcut: Option<SharedString>,
        danger: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let hover_bg = if danger {
            rgba(0xEF444422).into()
        } else {
            pal.accent_soft
        };
        let fg = if danger {
            rgb(0xE11D48).into()
        } else {
            pal.text_primary
        };
        let hover_fg = if danger {
            rgb(0xE11D48).into()
        } else {
            pal.accent
        };

        div()
            .id(id)
            .cursor_pointer()
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded(pal.pill_radius)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .text_xs()
            .text_color(fg)
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered {
                    this.set_submenu(None, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_click(this, window, cx);
            }))
            .child(div().flex_1().min_w_0().truncate().child(label.into()))
            .when_some(shortcut.filter(|s| !s.trim().is_empty()), |el, hk| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child(hk),
                )
            })
            .into_any_element()
    }

    fn render_submenu_trigger_row(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        target: ActiveSubmenu,
        disabled_badge: Option<SharedString>,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_disabled = disabled_badge.is_some();
        let is_open = !is_disabled && self.active_sub == Some(target);
        let hover_bg = pal.accent_soft;
        let hover_fg = pal.accent;

        let mut row = div()
            .id(id)
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded(pal.pill_radius)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_xs();

        if is_disabled {
            row = row
                .opacity(0.55)
                .text_color(pal.text_muted)
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.set_submenu(None, cx);
                    }
                }));
        } else {
            row = row
                .cursor_pointer()
                .bg(if is_open {
                    pal.accent_soft
                } else {
                    rgba(0x00000000).into()
                })
                .text_color(if is_open {
                    pal.accent
                } else {
                    pal.text_primary
                })
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.set_submenu(Some(target), cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_submenu(Some(target), cx);
                }));
        }

        row.child(div().flex_1().min_w_0().truncate().child(label.into()))
            .child(if let Some(badge) = disabled_badge {
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.0))
                    .bg(pal.pill_bg)
                    .text_color(pal.text_muted)
                    .text_xs()
                    .child(badge)
                    .into_any_element()
            } else {
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(if is_open { pal.accent } else { pal.text_muted })
                    .child("▸")
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_sub_section_header(title: impl Into<SharedString>, pal: &Palette) -> AnyElement {
        div()
            .px_2p5()
            .pt_1p5()
            .pb_0p5()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text_muted)
            .child(title.into())
            .into_any_element()
    }

    fn render_sub_empty_hint(text: impl Into<SharedString>, pal: &Palette) -> AnyElement {
        div()
            .px_2p5()
            .py_1()
            .text_xs()
            .text_color(pal.text_muted)
            .whitespace_normal()
            .child(text.into())
            .into_any_element()
    }

    fn render_sub_check_item(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        pal: &Palette,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let hover_bg = pal.accent_soft;
        let hover_fg = pal.accent;
        div()
            .id(id)
            .cursor_pointer()
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded(pal.pill_radius)
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .bg(if checked {
                pal.accent_soft
            } else {
                rgba(0x00000000).into()
            })
            .text_color(if checked {
                pal.accent
            } else {
                pal.text_primary
            })
            .font_weight(if checked {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_click(this, window, cx);
            }))
            .child(
                div()
                    .w(px(12.0))
                    .flex_shrink_0()
                    .text_center()
                    .text_color(pal.accent)
                    .child(if checked { "✓" } else { "" }),
            )
            .child(div().flex_1().min_w_0().truncate().child(label.into()))
            .into_any_element()
    }

    fn render_submenu_panel(
        &self,
        sub: ActiveSubmenu,
        surface_bg: Hsla,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ext_tag = i18n::t("Str_TrayExternalTag");
        let mut items: Vec<AnyElement> = Vec::new();

        match sub {
            ActiveSubmenu::ModelOrApi => {
                // 1. 纯文本本地模型
                items.push(Self::render_sub_section_header(
                    i18n::t("Str_SecTextModels"),
                    pal,
                ));
                if self.snap.text_models.is_empty() {
                    items.push(Self::render_sub_empty_hint(i18n::t("Str_TrayNoModel"), pal));
                } else {
                    for (idx, (name, active, is_ext)) in self.snap.text_models.iter().enumerate() {
                        let checked =
                            self.snap.is_local_engine && !self.snap.is_vision_mode && *active;
                        let label = if *is_ext {
                            format!("{name}{ext_tag}")
                        } else {
                            name.clone()
                        };
                        let picked = name.clone();
                        items.push(self.render_sub_check_item(
                            ("tm-text", idx),
                            label,
                            checked,
                            pal,
                            cx,
                            move |this, window, _| {
                                this.dispatch_and_close(
                                    NativeEvent::TraySwitchTextModel(picked.clone()),
                                    window,
                                );
                            },
                        ));
                    }
                }

                items.push(Self::render_divider(pal));

                // 2. 视觉一体模型
                items.push(Self::render_sub_section_header(
                    i18n::t("Str_SecVisionModels"),
                    pal,
                ));
                if self.snap.vision_models.is_empty() {
                    items.push(Self::render_sub_empty_hint(
                        i18n::t("Str_TrayNoVisionModel"),
                        pal,
                    ));
                } else {
                    for (idx, (name, active, is_ext)) in self.snap.vision_models.iter().enumerate()
                    {
                        let checked =
                            self.snap.is_local_engine && self.snap.is_vision_mode && *active;
                        let label = if *is_ext {
                            format!("{name}{ext_tag}")
                        } else {
                            name.clone()
                        };
                        let picked = name.clone();
                        items.push(self.render_sub_check_item(
                            ("tm-vis", idx),
                            label,
                            checked,
                            pal,
                            cx,
                            move |this, window, _| {
                                this.dispatch_and_close(
                                    NativeEvent::TraySwitchVisionModel(picked.clone()),
                                    window,
                                );
                            },
                        ));
                    }
                }

                items.push(Self::render_divider(pal));

                // 3. 在线接口
                items.push(Self::render_sub_section_header(i18n::t("Str_NavApi"), pal));
                if self.snap.api_profiles.is_empty() {
                    items.push(Self::render_sub_empty_hint(i18n::t("Str_TrayNoApi"), pal));
                } else {
                    for (idx, (name, api_type, active)) in
                        self.snap.api_profiles.iter().enumerate()
                    {
                        let checked = !self.snap.is_local_engine && *active;
                        let label = format!("{name} ({})", api_type.to_uppercase());
                        let picked = name.clone();
                        items.push(self.render_sub_check_item(
                            ("tm-api", idx),
                            label,
                            checked,
                            pal,
                            cx,
                            move |this, window, _| {
                                this.dispatch_and_close(
                                    NativeEvent::TraySwitchApiProfile(picked.clone()),
                                    window,
                                );
                            },
                        ));
                    }
                }
            }
            ActiveSubmenu::OcrModels => {
                items.push(Self::render_sub_section_header(
                    i18n::t("Str_SecOcrModels"),
                    pal,
                ));
                if self.snap.ocr_models.is_empty() {
                    items.push(Self::render_sub_empty_hint(
                        i18n::t("Str_TrayNoOcrModel"),
                        pal,
                    ));
                } else {
                    for (idx, (name, active, is_ext)) in self.snap.ocr_models.iter().enumerate() {
                        let label = if *is_ext {
                            format!("{name}{ext_tag}")
                        } else {
                            name.clone()
                        };
                        let picked = name.clone();
                        items.push(self.render_sub_check_item(
                            ("tm-ocr", idx),
                            label,
                            *active,
                            pal,
                            cx,
                            move |this, window, _| {
                                this.dispatch_and_close(
                                    NativeEvent::TraySwitchOcrModel(picked.clone()),
                                    window,
                                );
                            },
                        ));
                    }
                }
            }
        }

        let max_sub_h = (self.placement.logical_h - TRAY_SHADOW_PAD * 2.0).max(200.0);
        let slide_x = if self.placement.submenu_on_left {
            6.0
        } else {
            -6.0
        };

        div()
            .id("tray-submenu-card")
            .w(px(TRAY_SUB_WIDTH))
            .min_w(px(TRAY_SUB_WIDTH))
            .flex_shrink_0()
            .max_h(px(max_sub_h))
            .bg(surface_bg)
            .border_1()
            .border_color(pal.border)
            .rounded(pal.card_radius)
            .shadow_lg()
            .overflow_hidden()
            // 阻止点击子菜单本身冒泡到外层透明背景导致误关
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("tray-submenu-scroll")
                    .w_full()
                    .max_h(px(max_sub_h))
                    .overflow_y_scroll()
                    .p_1p5()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(items),
            )
            .with_animation(
                ("tray-sub-anim", self.sub_anim_gen),
                motion::tab_enter_animation(),
                move |el, delta| {
                    el.opacity(delta.clamp(0.0, 1.0))
                        .left(px(slide_x * (1.0 - delta)))
                },
            )
            .into_any_element()
    }

    fn render_main_panel(
        &self,
        surface_bg: Hsla,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ocr_hk = (!self.snap.hotkey_ocr.trim().is_empty())
            .then(|| SharedString::from(self.snap.hotkey_ocr.clone()));
        let ocr_copy_hk = (!self.snap.hotkey_ocr_copy.trim().is_empty())
            .then(|| SharedString::from(self.snap.hotkey_ocr_copy.clone()));

        let ocr_badge = self
            .snap
            .vision_takeover
            .then(|| SharedString::from(i18n::t("Str_TrayOcrByVisionBadge")));

        let ver_action_label = if self.snap.has_pending_update {
            format!("v{} · {}", self.snap.version, i18n::t("Str_TrayRestartUpdate"))
        } else {
            format!("v{} · {}", self.snap.version, i18n::t("Str_TrayCheckUpdate"))
        };
        let has_pending_upd = self.snap.has_pending_update;

        div()
            .id("tray-main-card")
            .w(px(TRAY_MAIN_WIDTH))
            .min_w(px(TRAY_MAIN_WIDTH))
            .flex_shrink_0()
            .bg(surface_bg)
            .border_1()
            .border_color(pal.border)
            .rounded(pal.card_radius)
            .shadow_lg()
            .p_1p5()
            .flex()
            .flex_col()
            .gap_0p5()
            // 阻止点击主菜单本身冒泡到外层透明背景
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // === 触发动作区 ===
            .child(self.render_action_row(
                "tray-act-ocr",
                i18n::t("Str_TrayOcr"),
                ocr_hk,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::TriggerOcrTranslate, window);
                },
            ))
            .child(self.render_action_row(
                "tray-act-ocr-delayed",
                i18n::t("Str_TrayOcrDelayed"),
                Some(SharedString::from(i18n::t("Str_TrayOcrDelayedSub"))),
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(
                        NativeEvent::TriggerDelayedOcrTranslate { delay_secs: 3 },
                        window,
                    );
                },
            ))
            .child(self.render_action_row(
                "tray-act-ocr-copy",
                i18n::t("Str_TrayOcrCopyShort"),
                ocr_copy_hk,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::TriggerOcrCopy, window);
                },
            ))
            .child(self.render_action_row(
                "tray-act-manual",
                i18n::t("Str_TrayInput"),
                None,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::OpenManualInput, window);
                },
            ))
            .child(Self::render_divider(pal))
            // === 模型与引擎区 ===
            .child(self.render_submenu_trigger_row(
                "tray-sub-model",
                i18n::t("Str_TraySwitchEngineModel"),
                ActiveSubmenu::ModelOrApi,
                None,
                pal,
                cx,
            ))
            .child(self.render_submenu_trigger_row(
                "tray-sub-ocr",
                i18n::t("Str_TrayOcrModel"),
                ActiveSubmenu::OcrModels,
                ocr_badge,
                pal,
                cx,
            ))
            .child(self.render_action_row(
                "tray-act-comp",
                i18n::t("Str_CompTitle"),
                None,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::OpenComponents(None), window);
                },
            ))
            .child(Self::render_divider(pal))
            // === 窗口与底部区 ===
            .when_some(
                self.snap.last_fullscreen_blocked.clone(),
                |el, (proc_name, display_name)| {
                    let shown = if display_name.trim().is_empty() {
                        proc_name.clone()
                    } else {
                        display_name.clone()
                    };
                    el.child(self.render_action_row(
                        "tray-act-allow-fs-app",
                        i18n::format("Str_TrayAllowFullscreenAppFmt", &[&shown]),
                        None,
                        false,
                        pal,
                        cx,
                        move |this, window, _| {
                            this.dispatch_and_close(
                                NativeEvent::TrayAllowFullscreenApp(
                                    proc_name.clone(),
                                    display_name.clone(),
                                ),
                                window,
                            );
                        },
                    ))
                },
            )
            .when(self.snap.open_popup_count >= 2, |el| {
                let count_str = self.snap.open_popup_count.to_string();
                el.child(self.render_action_row(
                    "tray-act-close-all-popups",
                    i18n::format("Str_TrayCloseAllPopupsFmt", &[&count_str]),
                    None,
                    false,
                    pal,
                    cx,
                    |this, window, _| {
                        this.dispatch_and_close(NativeEvent::CloseAllPopups, window);
                    },
                ))
            })
            .child(self.render_action_row(
                "tray-act-settings",
                i18n::t("Str_SetWinTitle"),
                None,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::OpenSettings, window);
                },
            ))
            .child(self.render_action_row(
                "tray-act-history",
                i18n::t("Str_TrayHistory"),
                None,
                false,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::OpenHistory, window);
                },
            ))
            .child(self.render_action_row(
                "tray-act-update",
                ver_action_label,
                None,
                false,
                pal,
                cx,
                move |this, window, _| {
                    let ev = if has_pending_upd {
                        NativeEvent::TrayApplyUpdate
                    } else {
                        NativeEvent::TrayCheckUpdate
                    };
                    this.dispatch_and_close(ev, window);
                },
            ))
            .child(self.render_action_row(
                "tray-act-quit",
                i18n::t("Str_TrayExit"),
                None,
                true,
                pal,
                cx,
                |this, window, _| {
                    this.dispatch_and_close(NativeEvent::QuitApp, window);
                },
            ))
            .into_any_element()
    }
}

impl Render for TrayMenuWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        let surface_bg = Self::menu_surface_bg(style.opacity, &pal);

        let main_panel = self.render_main_panel(surface_bg, &pal, cx);
        let sub_panel = self
            .active_sub
            .map(|sub| self.render_submenu_panel(sub, surface_bg, &pal, cx));

        let row = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(TRAY_SUB_GAP))
            .when(self.placement.anchor_bottom, |el| el.items_end())
            .when(!self.placement.anchor_bottom, |el| el.items_start());

        let row = if self.placement.submenu_on_left {
            row.justify_end()
                .when_some(sub_panel, |el, s| el.child(s))
                .child(main_panel)
        } else {
            row.justify_start()
                .child(main_panel)
                .when_some(sub_panel, |el, s| el.child(s))
        };

        div()
            .id("tray-menu-backdrop")
            .track_focus(&self.focus_handle)
            .size_full()
            .p(px(TRAY_SHADOW_PAD))
            .bg(rgba(0x00000000))
            .text_color(pal.text_primary)
            .font_family(pal.font_family)
            .flex()
            .flex_col()
            .when(self.placement.anchor_bottom, |el| el.justify_end())
            .when(!self.placement.anchor_bottom, |el| el.justify_start())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, _| {
                if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                    this.dismiss(window);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.dismiss(window);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, _| {
                    this.dismiss(window);
                }),
            )
            .child(row)
    }
}
