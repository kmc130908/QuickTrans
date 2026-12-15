use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::state::AppRuntime;
use crate::styles::{AppStyleState, StylePreset};
use crate::ui::popup::{PopupPreviewSpec, PopupPreviewWindow};
use crate::win_bridge;

use super::widgets::{
    compact_outline_btn, decode_icon_preview, toolbar_outline_btn, toolbar_primary_btn,
};
use super::SettingsWindow;

impl SettingsWindow {
    fn build_preview_spec(&self) -> PopupPreviewSpec {
        let style = AppRuntime::style_from_config(&self.draft);
        PopupPreviewSpec {
            width: (self.draft.popup_width as f32).clamp(460.0, 840.0),
            source_max_height: (self.draft.popup_source_max_height as f32).clamp(80.0, 360.0),
            result_max_height: (self.draft.popup_result_max_height as f32).clamp(180.0, 640.0),
            opacity: style.opacity,
            font_scale: style.font_scale,
            preset: style.preset,
            dark: style.dark,
            hide_source: self.draft.popup_hide_source,
            show_mode_tabs: self.draft.popup_show_mode_tabs,
            engine_label: self.rt.engine_display_label(&self.draft),
        }
    }

    pub(super) fn sync_preview_popup(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(view)) = (self.preview_popup, self.preview_view.clone()) else {
            return;
        };
        let spec = self.build_preview_spec();
        let alive = cx
            .update_window(handle, |_, window, cx| {
                view.update(cx, |v, cx| v.update_spec(spec, window, cx));
            })
            .is_ok();
        if !alive {
            self.preview_popup = None;
            self.preview_view = None;
        }
    }

    pub(super) fn close_preview_popup(&mut self, cx: &mut Context<Self>) {
        self.preview_view = None;
        if let Some(handle) = self.preview_popup.take() {
            let _ = cx.update_window(handle, |_, window, _| {
                window.remove_window();
            });
        }
    }

    fn toggle_preview_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.preview_popup.take() {
            self.preview_view = None;
            let was_alive = cx
                .update_window(handle, |_, w, _| {
                    w.remove_window();
                })
                .is_ok();
            cx.notify();
            if was_alive {
                return;
            }
        }

        let spec = self.build_preview_spec();
        let logical_w = spec.width;
        let logical_h = spec.window_height();
        let settings_hwnd = win_bridge::extract_hwnd(window);
        let placement =
            win_bridge::compute_preview_popup_placement(settings_hwnd, logical_w, logical_h);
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
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            inactive_frame_interval: None,
            window_background: WindowBackgroundAppearance::Transparent,
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };

        let built_view: Rc<RefCell<Option<Entity<PopupPreviewWindow>>>> =
            Rc::new(RefCell::new(None));
        let built_clone = built_view.clone();
        let task = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| PopupPreviewWindow::new(spec, placement, window, cx));
            *built_clone.borrow_mut() = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx).bg(rgba(0x00000000)))
        });

        cx.spawn(async move |this, cx| {
            if let Ok(handle) = task.await {
                let any_handle: AnyWindowHandle = handle.into();
                let view_opt = built_view.borrow_mut().take();
                let _ = this.update(cx, |settings, cx| {
                    settings.preview_popup = Some(any_handle);
                    settings.preview_view = view_opt;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn import_custom_icon(&mut self, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::t("Str_TrayIconImportBtn").into()),
        });
        let base_dir = self.rt.base_dir.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(src_path) = paths.into_iter().next() else {
                return;
            };
            let dst_ico = base_dir.join("custom-tray.ico");
            let dst_bg = dst_ico.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    win_bridge::import_custom_icon_to_ico(&src_path, &dst_bg)?;
                    let bytes = fs::read(&dst_bg)
                        .map_err(|e| format!("读取已生成的图标文件失败：{e}"))?;
                    Ok::<Vec<u8>, String>(bytes)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(bytes) => {
                        let path_str = dst_ico.to_string_lossy().to_string();
                        view.custom_icon_preview = decode_icon_preview(&bytes);
                        view.draft.tray_icon_style = 5;
                        view.draft.custom_tray_icon_path = path_str.clone();
                        win_bridge::set_active_app_icon(5, &path_str);
                        view.commit_auto_save(None, cx);
                        view.status_hint =
                            Some(SharedString::from(i18n::t("Str_TrayIconImportOk")));
                    }
                    Err(e) => {
                        view.status_hint = Some(SharedString::from(e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_page_appearance(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let style = cx.global::<AppStyleState>().clone();

        div()
            .flex()
            .flex_col()
            .gap(pal.row_gap)
            // 卡片 1：界面风格
            .child(self.render_card(
                &i18n::t("Str_SecSkin"),
                pal,
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .gap_2p5()
                    .children(StylePreset::ALL.iter().enumerate().map(|(idx, &preset)| {
                        let skin_key = match preset {
                            StylePreset::Win11Fluent => "fluent",
                            StylePreset::ShadcnCompact => "shadcn",
                            StylePreset::SoftCapsule => "capsule",
                        };
                        let selected = self.draft.ui_skin == skin_key;
                        let preview_pal = preset.palette(style.dark);
                        div()
                            .id(("skin-card", idx))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .p_3()
                            .rounded(preview_pal.card_radius)
                            .bg(if selected {
                                pal.accent_soft
                            } else {
                                pal.card_elevated_bg
                            })
                            .border_2()
                            .border_color(if selected { pal.accent } else { pal.divider })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(preset.title()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .w(px(12.0))
                                            .h(px(12.0))
                                            .rounded_full()
                                            .bg(preview_pal.accent),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .line_height(relative(1.4))
                                    .child(preset.subtitle()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.draft.ui_skin = skin_key.into();
                                this.apply_visual_preview(window, cx);
                                this.commit_auto_save(Some(window), cx);
                            }))
                    }))
                    .into_any_element(),
            ))
            // 卡片 2：外观
            .child(self.render_card(
                &i18n::t("Str_P3SecLook"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "app-theme",
                        i18n::t("Str_P3LblTheme"),
                        "切换浅色、深色或跟随 Windows 系统主题",
                        Self::render_select_box(&self.theme_select, 200.0, false),
                        pal,
                    ))
                    .child(self.render_slider_row(
                        "app-font",
                        i18n::t("Str_P3LblFont"),
                        "100%",
                        "缩放全局界面字号，范围 85%–135%",
                        &self.font_scale_slider,
                        &self.font_scale_input,
                        "%",
                        pal,
                    ))
                    .child(self.render_row(
                        "app-tray-icon",
                        i18n::t("Str_P3LblIcon"),
                        i18n::t("Str_Tip_TrayIconCustom"),
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children((1..=4i32).map(|style_id| {
                                let active = self.draft.tray_icon_style == style_id;
                                let preview =
                                    self.builtin_icon_previews[(style_id - 1) as usize].clone();
                                div()
                                    .id(("tray-icon-tile", style_id as usize))
                                    .cursor_pointer()
                                    .w(px(36.0))
                                    .h(px(36.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(pal.pill_radius)
                                    .bg(if active {
                                        pal.accent_soft
                                    } else {
                                        pal.card_elevated_bg
                                    })
                                    .border_2()
                                    .border_color(if active { pal.accent } else { pal.divider })
                                    .child(if let Some(p) = preview {
                                        img(p).w(px(24.0)).h(px(24.0)).into_any_element()
                                    } else {
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_secondary)
                                            .child(format!("#{style_id}"))
                                            .into_any_element()
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.draft.tray_icon_style = style_id;
                                        win_bridge::set_active_app_icon(
                                            style_id,
                                            &this.draft.custom_tray_icon_path,
                                        );
                                        this.commit_auto_save(Some(window), cx);
                                    }))
                            }))
                            .child({
                                let active = self.draft.tray_icon_style == 5;
                                let custom_preview = self.custom_icon_preview.clone();
                                let has_custom = custom_preview.is_some();
                                div()
                                    .id("tray-icon-custom-tile")
                                    .cursor_pointer()
                                    .w(px(36.0))
                                    .h(px(36.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(pal.pill_radius)
                                    .bg(if active {
                                        pal.accent_soft
                                    } else {
                                        pal.card_elevated_bg
                                    })
                                    .border_2()
                                    .border_color(if active { pal.accent } else { pal.divider })
                                    .child(if let Some(p) = custom_preview {
                                        img(p).w(px(24.0)).h(px(24.0)).into_any_element()
                                    } else {
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_muted)
                                            .child("+")
                                            .into_any_element()
                                    })
                                    .tooltip(move |window, cx| {
                                        Tooltip::element(move |_, _| {
                                            div()
                                                .max_w(px(340.0))
                                                .whitespace_normal()
                                                .text_xs()
                                                .line_height(relative(1.45))
                                                .child(i18n::t("Str_TrayIconCustom"))
                                        })
                                        .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if has_custom && !this.draft.custom_tray_icon_path.is_empty()
                                        {
                                            this.draft.tray_icon_style = 5;
                                            win_bridge::set_active_app_icon(
                                                5,
                                                &this.draft.custom_tray_icon_path,
                                            );
                                            this.commit_auto_save(Some(window), cx);
                                        } else {
                                            this.import_custom_icon(cx);
                                        }
                                    }))
                            })
                            .child(compact_outline_btn(
                                "tray-icon-import",
                                i18n::t("Str_TrayIconImportBtn"),
                                cx.listener(|this, _, _, cx| {
                                    this.import_custom_icon(cx);
                                }),
                            ))
                            .into_any_element(),
                        pal,
                    ))
                    .into_any_element(),
            ))
            // 卡片 3：翻译浮窗（标题右侧提供实时样板预览入口）
            .child({
                let preview_open = self.preview_popup.is_some();
                let on_toggle = cx.listener(|this, _, window, cx| {
                    this.toggle_preview_popup(window, cx);
                });
                let preview_btn = if preview_open {
                    toolbar_primary_btn(
                        "pop-preview-toggle",
                        i18n::t("Str_P3BtnClosePreview"),
                        on_toggle,
                    )
                } else {
                    toolbar_outline_btn(
                        "pop-preview-toggle",
                        i18n::t("Str_P3BtnPreviewPopup"),
                        on_toggle,
                    )
                }
                .into_any_element();

                let (model_supports_modes, model_disp_name) =
                    crate::engine::translator::current_model_supports_polish_explain(&self.draft);
                let mode_warn_msg = (self.draft.popup_show_mode_tabs && !model_supports_modes)
                    .then(|| {
                        SharedString::from(i18n::format(
                            "Str_Warn_ModelNoPolishExplainFmt",
                            &[&model_disp_name],
                        ))
                    });

                self.render_card_with_action(
                    &i18n::t("Str_SecPopupBehavior"),
                    Some(preview_btn),
                    pal,
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(self.render_row(
                            "pop-hide-source",
                            i18n::t("Str_P3HideSource"),
                            i18n::t("Str_Tip_HideSource"),
                            Switch::new("pop-hide-source-sw")
                                .checked(self.draft.popup_hide_source)
                                .on_click(cx.listener(|this, v: &bool, window, cx| {
                                    this.draft.popup_hide_source = *v;
                                    this.commit_auto_save(Some(window), cx);
                                }))
                                .into_any_element(),
                            pal,
                        ))
                        .child(self.render_row_with_amber_status(
                            "pop-show-mode-tabs",
                            i18n::t("Str_P3ShowModeTabs"),
                            i18n::t("Str_Tip_ShowModeTabs"),
                            mode_warn_msg,
                            style.dark,
                            Switch::new("pop-show-mode-tabs-sw")
                                .checked(self.draft.popup_show_mode_tabs)
                                .on_click(cx.listener(|this, v: &bool, window, cx| {
                                    this.draft.popup_show_mode_tabs = *v;
                                    this.commit_auto_save(Some(window), cx);
                                }))
                                .into_any_element(),
                            pal,
                        ))
                        .when(!self.draft.popup_hide_source, |el| {
                            el.child(self.render_slider_row(
                                "pop-src-h",
                                i18n::t("Str_P3LblSrcHeight"),
                                "96 px",
                                i18n::t("Str_Tip_PopupSize"),
                                &self.src_max_h_slider,
                                &self.src_max_h_input,
                                "px",
                                pal,
                            ))
                        })
                        .child(self.render_slider_row(
                            "pop-res-h",
                            i18n::t("Str_P3LblResHeight"),
                            "400 px",
                            "译文显示区域的最大高度，超出后自动滚动，范围 180–640 px",
                            &self.res_max_h_slider,
                            &self.res_max_h_input,
                            "px",
                            pal,
                        ))
                        .child(self.render_slider_row(
                            "pop-width",
                            "浮窗宽度",
                            "580 px",
                            "翻译浮窗的默认宽度，范围 460–840 px",
                            &self.width_slider,
                            &self.width_input,
                            "px",
                            pal,
                        ))
                        .child(self.render_slider_row(
                            "pop-opacity",
                            "浮窗背景不透明度",
                            "100%",
                            "调节翻译浮窗背景不透明度，范围 55%–100%",
                            &self.opacity_slider,
                            &self.opacity_input,
                            "%",
                            pal,
                        ))
                        .child(self.render_row(
                            "pop-multi-mode",
                            i18n::t("Str_P3PopupMultiMode"),
                            i18n::t("Str_Tip_PopupMultiMode"),
                            Self::render_select_box(&self.popup_multi_mode_select, 200.0, false),
                            pal,
                        ))
                        .child(self.render_row(
                            "pop-auto-close",
                            "失焦自动关闭浮窗",
                            i18n::t("Str_Tip_PopupAutoClose"),
                            Switch::new("pop-auto-close-sw")
                                .checked(self.draft.popup_auto_close)
                                .on_click(cx.listener(|this, v: &bool, window, cx| {
                                    this.draft.popup_auto_close = *v;
                                    this.commit_auto_save(Some(window), cx);
                                }))
                                .into_any_element(),
                            pal,
                        ))
                        .when(self.draft.popup_auto_close, |el| {
                            el.child(self.render_row(
                                "pop-auto-close-sec",
                                "失焦关闭延迟",
                                "切换窗口后等待指定秒数再自动关闭浮窗",
                                Self::render_select_box(&self.auto_close_sec_select, 200.0, false),
                                pal,
                            ))
                            .child(self.render_row(
                                "pop-hover-pause",
                                "悬停暂停自动关闭",
                                "鼠标悬停在浮窗上、推理中或朗读时暂停失焦倒计时",
                                Switch::new("pop-hover-pause-sw")
                                    .checked(self.draft.popup_auto_close_pause_on_hover)
                                    .on_click(cx.listener(|this, v: &bool, window, cx| {
                                        this.draft.popup_auto_close_pause_on_hover = *v;
                                        this.commit_auto_save(Some(window), cx);
                                    }))
                                    .into_any_element(),
                                pal,
                            ))
                        })
                        .child(self.render_row(
                            "pop-timed-close",
                            i18n::t("Str_P3TimedClose"),
                            i18n::t("Str_Tip_TimedClose"),
                            Switch::new("pop-timed-close-sw")
                                .checked(self.draft.popup_timed_close_enabled)
                                .on_click(cx.listener(|this, v: &bool, window, cx| {
                                    this.draft.popup_timed_close_enabled = *v;
                                    this.commit_auto_save(Some(window), cx);
                                }))
                                .into_any_element(),
                            pal,
                        ))
                        .when(self.draft.popup_timed_close_enabled, |el| {
                            el.child(self.render_row(
                                "pop-timed-close-sec",
                                "定时关闭时长",
                                "翻译完成后经过指定秒数自动收起浮窗",
                                Self::render_select_box(&self.timed_close_sec_select, 200.0, false),
                                pal,
                            ))
                        })
                        .into_any_element(),
                )
            })
            .into_any_element()
    }
}
