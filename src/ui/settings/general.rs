use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::platform::{dnd, hotkey};

use super::widgets::{compact_outline_btn, rgba_24_to_render_image};
use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn set_running_apps(&mut self, apps: Vec<dnd::RunningAppInfo>) {
        for app in &apps {
            if !self.running_app_icons.contains_key(&app.process_name)
                && let Some(rgba) = app.icon_rgba.as_deref()
                && let Some(render_img) = rgba_24_to_render_image(rgba)
            {
                self.running_app_icons
                    .insert(app.process_name.clone(), render_img);
            }
        }
        self.running_apps = apps;
    }
    fn hotkey_slot_entity(&self, slot: usize) -> &Entity<gpui_kit::component::input::InputState> {
        match slot {
            0 => &self.hk_translate,
            1 => &self.hk_ocr,
            2 => &self.hk_ocr_copy,
            _ => &self.hk_replace,
        }
    }

    fn record_hotkey_keydown(
        &mut self,
        slot: usize,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.is_held {
            return;
        }
        let mods = ev.keystroke.modifiers;
        let key_lower = ev.keystroke.key.trim().to_ascii_lowercase();
        if !mods.control && !mods.alt && !mods.shift && !mods.platform && key_lower == "escape" {
            cx.stop_propagation();
            self.focused_hotkey_slot = None;
            self.rt.set_hotkeys_suspended(false);
            window.blur(cx);
            cx.notify();
            return;
        }

        let shift = mods.shift || hotkey::is_shift_key_down();
        let numpad_add = ev.keystroke.key == "+" && hotkey::is_numpad_add_key_down();
        let Some(recorded) = hotkey::format_recorded_keystroke(
            mods.control,
            mods.alt,
            shift,
            mods.platform,
            &ev.keystroke.key,
            numpad_add,
        ) else {
            return;
        };

        cx.stop_propagation();
        let current = [
            self.hk_translate.read(cx).value().trim().to_string(),
            self.hk_ocr.read(cx).value().trim().to_string(),
            self.hk_ocr_copy.read(cx).value().trim().to_string(),
            self.hk_replace.read(cx).value().trim().to_string(),
        ];
        let (next, swapped_with) = hotkey::resolve_recorded_hotkey_update(&current, slot, &recorded);

        self.suppress_input_dirty = true;
        let slot_val = next[slot].clone();
        self.hotkey_slot_entity(slot)
            .update(cx, |s, cx| s.set_value(slot_val, window, cx));
        if let Some(peer) = swapped_with {
            let peer_val = next[peer].clone();
            self.hotkey_slot_entity(peer)
                .update(cx, |s, cx| s.set_value(peer_val, window, cx));
        }
        self.suppress_input_dirty = false;

        self.hotkey_probe_cache.borrow_mut().clear();
        self.commit_auto_save(Some(window), cx);
        if let Some(peer) = swapped_with {
            const SLOT_NAMES: [&str; 4] = ["划词", "截图", "纯OCR", "替换"];
            self.show_capsule_toast(
                format!("已自动互换快捷键：{} ↔ {}", SLOT_NAMES[slot], SLOT_NAMES[peer]),
                false,
                2200,
                cx,
            );
        }
        cx.notify();
    }

    fn hotkey_hint(
        &self,
        spec: &str,
        all_specs: &[&str],
        self_idx: usize,
        allow_empty: bool,
        cx: &mut Context<Self>,
    ) -> (String, bool) {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return if allow_empty {
                ("已禁用".into(), false)
            } else {
                ("热键不能为空".into(), true)
            };
        }
        let parsed = match hotkey::parse_hotkey(trimmed) {
            Ok(p) => p,
            Err(e) => return (e, true),
        };
        for (i, other) in all_specs.iter().enumerate() {
            if i != self_idx
                && let Ok(op) = hotkey::parse_hotkey(other)
                && op == parsed
            {
                return ("与其他热键重复".into(), true);
            }
        }
        if let Some(common) = hotkey::common_conflict_label(trimmed) {
            return (format!("与常见「{common}」快捷键重叠"), true);
        }
        let cache_key = trimmed.to_ascii_lowercase();
        if let Some(entry) = self.hotkey_probe_cache.borrow().get(&cache_key) {
            return match entry {
                Some(res) => res.clone(),
                None => ("检测中…".into(), false),
            };
        }
        self.hotkey_probe_cache
            .borrow_mut()
            .insert(cache_key.clone(), None);

        let spec_owned = trimmed.to_string();
        let own_owned = [
            self.last_saved.hotkey.clone(),
            self.last_saved.ocr_hotkey.clone(),
            self.last_saved.ocr_copy_hotkey.clone(),
            self.last_saved.replace_hotkey.clone(),
        ];
        cx.spawn(async move |this, cx| {
            let probed = cx
                .background_executor()
                .spawn(async move {
                    let own_refs = [
                        own_owned[0].as_str(),
                        own_owned[1].as_str(),
                        own_owned[2].as_str(),
                        own_owned[3].as_str(),
                    ];
                    match hotkey::probe_system_available(&spec_owned, &own_refs) {
                        Ok(()) => ("可用".to_string(), false),
                        Err(e) if e == "system_occupied" => {
                            ("被系统或其他程序占用".to_string(), true)
                        }
                        Err(e) => (e, true),
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.hotkey_probe_cache
                    .borrow_mut()
                    .insert(cache_key, Some(probed));
                cx.notify();
            });
        })
        .detach();
        ("检测中…".into(), false)
    }

    pub(super) fn render_page_general(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hk1_val = self.hk_translate.read(cx).value();
        let hk2_val = self.hk_ocr.read(cx).value();
        let hk3_val = self.hk_ocr_copy.read(cx).value();
        let hk4_val = self.hk_replace.read(cx).value();
        let all_hks = [
            hk1_val.as_ref(),
            hk2_val.as_ref(),
            hk3_val.as_ref(),
            hk4_val.as_ref(),
        ];
        let (h1_msg, h1_warn) = self.hotkey_hint(&hk1_val, &all_hks, 0, false, cx);
        let (h2_msg, h2_warn) = self.hotkey_hint(&hk2_val, &all_hks, 1, false, cx);
        let (h3_msg, h3_warn) = self.hotkey_hint(&hk3_val, &all_hks, 2, true, cx);
        let (h4_msg, h4_warn) = self.hotkey_hint(&hk4_val, &all_hks, 3, false, cx);

        let is_local = !self.draft.engine.eq_ignore_ascii_case("api");
        let quick_langs = self.draft.quick_languages.clone();

        div()
            .flex()
            .flex_col()
            .gap(pal.row_gap)
            // 卡片 1：翻译渠道与界面语言
            .child(self.render_card(
                &i18n::t("Str_P0SecChannel"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "gen-channel",
                        i18n::t("Str_P0SecChannel"),
                        i18n::t("Str_P0LocalRadio"),
                        self.render_pill_group(
                            "eng-channel",
                            &[(true, "本地大模型"), (false, "在线接口 API")],
                            is_local,
                            pal,
                            |this, local, window, cx| {
                                this.draft.engine = if local { "local" } else { "api" }.into();
                                this.commit_auto_save(Some(window), cx);
                            },
                            cx,
                        ),
                        pal,
                    ))
                    .child(self.render_row(
                        "gen-uilang",
                        i18n::t("Str_P0LblUiLang"),
                        "切换设置页、托盘菜单与浮窗界面语言，并自动适配默认目标语言",
                        Self::render_select_box(&self.ui_lang_select, 200.0, false),
                        pal,
                    ))
                    .into_any_element(),
            ))
            // 卡片 2：快捷键
            .child(self.render_card(
                &i18n::t("Str_P0SecHotkeys"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row_with_status(
                        "hk-trans",
                        i18n::t("Str_P0LblHotkey"),
                        i18n::t("Str_P0HintHotkey"),
                        if h1_warn {
                            Some((SharedString::from(h1_msg), true))
                        } else {
                            None
                        },
                        div()
                            .w(px(200.0))
                            .when(h1_warn, |el| {
                                el.border_1()
                                    .border_color(rgb(0xE11D48))
                                    .rounded(px(6.0))
                            })
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                this.record_hotkey_keydown(0, ev, window, cx);
                            }))
                            .child(Input::new(&self.hk_translate))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row_with_status(
                        "hk-ocr",
                        i18n::t("Str_P0LblOcrHotkey"),
                        i18n::t("Str_P0HintOcr"),
                        if h2_warn {
                            Some((SharedString::from(h2_msg), true))
                        } else {
                            None
                        },
                        div()
                            .w(px(200.0))
                            .when(h2_warn, |el| {
                                el.border_1()
                                    .border_color(rgb(0xE11D48))
                                    .rounded(px(6.0))
                            })
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                this.record_hotkey_keydown(1, ev, window, cx);
                            }))
                            .child(Input::new(&self.hk_ocr))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row_with_status(
                        "hk-ocrcopy",
                        i18n::t("Str_P0OcrCopyHotkey"),
                        i18n::t("Str_P0HintOcrCopy"),
                        if h3_warn {
                            Some((SharedString::from(h3_msg), true))
                        } else {
                            None
                        },
                        div()
                            .w(px(200.0))
                            .when(h3_warn, |el| {
                                el.border_1()
                                    .border_color(rgb(0xE11D48))
                                    .rounded(px(6.0))
                            })
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                this.record_hotkey_keydown(2, ev, window, cx);
                            }))
                            .child(Input::new(&self.hk_ocr_copy))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row_with_status(
                        "hk-replace",
                        i18n::t("Str_P0LblReplaceHotkey"),
                        i18n::t("Str_P0HintReplace"),
                        if h4_warn {
                            Some((SharedString::from(h4_msg), true))
                        } else {
                            None
                        },
                        div()
                            .w(px(200.0))
                            .when(h4_warn, |el| {
                                el.border_1()
                                    .border_color(rgb(0xE11D48))
                                    .rounded(px(6.0))
                            })
                            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                this.record_hotkey_keydown(3, ev, window, cx);
                            }))
                            .child(Input::new(&self.hk_replace))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "hk-dblc",
                        i18n::t("Str_P0DoubleCtrlC"),
                        i18n::t("Str_Tip_DoubleCtrlC"),
                        Switch::new("cfg-double-c")
                            .checked(self.draft.double_ctrl_c_enabled)
                            .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                this.draft.double_ctrl_c_enabled = *checked;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .into_any_element(),
            ))
            // 卡片 3：语言与取词
            .child(self.render_card(
                &i18n::t("Str_P0SecLangGrab"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "lang-target",
                        i18n::t("Str_P0LblTargetLang"),
                        i18n::t("Str_Tip_TargetLang"),
                        Self::render_select_box(&self.target_lang_select, 200.0, false),
                        pal,
                    ))
                    .child(self.render_row(
                        "lang-secondary",
                        i18n::t("Str_P0LblSecondaryTarget"),
                        i18n::t("Str_P0AutoDir"),
                        Self::render_select_box(&self.secondary_lang_select, 200.0, false),
                        pal,
                    ))
                    .child(self.render_stacked_row(
                        "lang-quick",
                        i18n::t("Str_PopupLangManageTip"),
                        i18n::t("Str_PopupLangEditHint"),
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .children(i18n::ALL_TARGET_LANGUAGES.iter().enumerate().map(
                                        |(idx, &lang)| {
                                            let active = quick_langs.iter().any(|l| l == lang);
                                            div()
                                                .id(("cfg-qlang", idx))
                                                .cursor_pointer()
                                                .px_2p5()
                                                .py_1()
                                                .rounded(pal.pill_radius)
                                                .text_xs()
                                                .font_weight(if active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .bg(if active { pal.accent } else { pal.pill_bg })
                                                .text_color(if active {
                                                    pal.accent_fg
                                                } else {
                                                    pal.text_secondary
                                                })
                                                .child(i18n::lang_display_name(lang))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    if let Some(pos) = this
                                                        .draft
                                                        .quick_languages
                                                        .iter()
                                                        .position(|l| l == lang)
                                                    {
                                                        if this.draft.quick_languages.len() > 1 {
                                                            this.draft.quick_languages.remove(pos);
                                                            this.commit_auto_save(Some(window), cx);
                                                        }
                                                    } else {
                                                        this.draft
                                                            .quick_languages
                                                            .push(lang.into());
                                                        this.commit_auto_save(Some(window), cx);
                                                    }
                                                }))
                                        },
                                    )),
                            )
                            .child(
                                div().flex().justify_end().child(compact_outline_btn(
                                    "cfg-qlang-reset",
                                    "恢复默认",
                                    cx.listener(|this, _, window, cx| {
                                        this.draft.quick_languages =
                                            i18n::default_quick_languages_for_ui(
                                                &this.draft.ui_language,
                                            );
                                        this.commit_auto_save(Some(window), cx);
                                    }),
                                )),
                            )
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "grab-mode",
                        "划词取词方式",
                        "自动模式优先无副作用 UIA，超时 800ms 后自动降级剪贴板",
                        Self::render_select_box(&self.grab_mode_select, 200.0, false),
                        pal,
                    ))
                    .child(self.render_row(
                        "smart-join",
                        "智能合并文档多余换行",
                        "自动拼接 PDF/文档断行与英文连字符，保留自然空行段落",
                        Switch::new("cfg-join")
                            .checked(self.draft.smart_join_lines)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.smart_join_lines = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "word-dict",
                        "单词自动词典模式",
                        "划选英文单词时自动输出音标、词性与例句",
                        Switch::new("cfg-dict")
                            .checked(self.draft.word_dict_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.word_dict_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "save-hist",
                        "保存翻译历史记录",
                        "在本地保存最近的翻译记录，便于随时回查",
                        Switch::new("cfg-hist")
                            .checked(self.draft.history_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.history_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "hist-max-items",
                        i18n::t("Str_P0LblHistoryMax"),
                        i18n::t("Str_Tip_HistoryMax"),
                        Self::render_select_box(&self.history_max_select, 200.0, false),
                        pal,
                    ))
                    .into_any_element(),
            ))
            // 卡片 4：启动与系统
            .child(self.render_card(
                &i18n::t("Str_SecStartup"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "sys-autostart",
                        "开机自动启动",
                        "登录 Windows 时静默启动并驻留系统托盘",
                        Switch::new("cfg-autostart")
                            .checked(self.draft.auto_start)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.auto_start = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "sys-startup-win",
                        "启动时弹出设置页",
                        "手动打开应用时显示设置窗口；关闭后将直接静默驻留托盘",
                        Switch::new("cfg-startup-win")
                            .checked(self.draft.show_settings_on_startup)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.show_settings_on_startup = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "sys-idle-trim",
                        i18n::t("Str_IdleMemTrim"),
                        i18n::t("Str_Tip_IdleMemTrim"),
                        Switch::new("cfg-idle-trim")
                            .checked(self.draft.idle_memory_trim_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.idle_memory_trim_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .when(self.draft.idle_memory_trim_enabled, |el| {
                        el.child(self.render_row(
                            "sys-idle-trim-delay",
                            i18n::t("Str_IdleMemTrimDelay"),
                            i18n::t("Str_Tip_IdleMemTrimDelay"),
                            Self::render_select_box(&self.idle_memory_trim_select, 200.0, false),
                            pal,
                        ))
                    })
                    .into_any_element(),
            ))
            // 卡片 5：免打扰与黑名单
            .child(self.render_card(
                &i18n::t("Str_P4SecFullscreen"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "dnd-game",
                        i18n::t("Str_P4DndGame"),
                        "全屏游戏运行在前台时自动暂停翻译热键",
                        Switch::new("cfg-dnd-game")
                            .checked(self.draft.dnd_fullscreen_game)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.dnd_fullscreen_game = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "dnd-video",
                        "全屏视频免打扰",
                        i18n::t("Str_Tip_DndVideo"),
                        Switch::new("cfg-dnd-video")
                            .checked(self.draft.dnd_fullscreen_video)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.dnd_fullscreen_video = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .when(
                        self.draft.dnd_fullscreen_game
                            || self.draft.dnd_fullscreen_video
                            || !self.draft.dnd_fullscreen_whitelist.is_empty(),
                        |el| {
                            let wl_items = self.draft.dnd_fullscreen_whitelist.clone();
                            el.child(self.render_stacked_row(
                                "dnd-fs-whitelist",
                                i18n::t("Str_P4FullscreenWhitelistTitle"),
                                i18n::t("Str_Tip_FullscreenWhitelist"),
                                if wl_items.is_empty() {
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_muted)
                                        .child(i18n::t("Str_P4FullscreenWhitelistEmpty"))
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_1p5()
                                        .children(wl_items.into_iter().enumerate().map(
                                            |(idx, proc_name)| {
                                                let remove_name = proc_name.clone();
                                                let hover_bg: Hsla = rgba(0xEF444422).into();
                                                let hover_fg: Hsla = rgb(0xDC2626).into();
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .pl_2p5()
                                                    .pr_1p5()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .bg(pal.success.opacity(0.12))
                                                    .border_1()
                                                    .border_color(pal.success.opacity(0.38))
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(pal.success)
                                                            .child(proc_name),
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("dnd-fs-wl-rm", idx))
                                                            .cursor_pointer()
                                                            .w(px(16.0))
                                                            .h(px(16.0))
                                                            .rounded_full()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_xs()
                                                            .text_color(pal.text_secondary)
                                                            .hover(move |s| {
                                                                s.bg(hover_bg).text_color(hover_fg)
                                                            })
                                                            .child("×")
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.draft
                                                                        .dnd_fullscreen_whitelist
                                                                        .retain(|x| {
                                                                            x != &remove_name
                                                                        });
                                                                    this.commit_auto_save(
                                                                        Some(window),
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                            },
                                        ))
                                        .into_any_element()
                                },
                                pal,
                            ))
                        },
                    )
                    .child(self.render_row(
                        "dnd-bl",
                        "启用应用黑名单",
                        "黑名单中的进程处于前台时自动忽略翻译热键",
                        Switch::new("cfg-dnd-bl")
                            .checked(self.draft.dnd_blacklist_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.dnd_blacklist_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(
                        div()
                            .pt_1()
                            .child(Input::new(&self.blacklist_input).cleanable(true)),
                    )
                    // 运行中桌面进程快选列表
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .pt_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(i18n::t("Str_P4LblRunningApps")),
                                    )
                                    .child(compact_outline_btn(
                                        "dnd-refresh-apps",
                                        i18n::t("Str_P4RefreshApps"),
                                        cx.listener(|_, _, _, cx| {
                                            cx.spawn(async move |this, cx| {
                                                let apps = cx
                                                    .background_executor()
                                                    .spawn(async { dnd::get_running_apps() })
                                                    .await;
                                                let _ = this.update(cx, |view, cx| {
                                                    view.set_running_apps(apps);
                                                    view.status_hint = Some(SharedString::from(
                                                        i18n::t("Str_MsgAppsRefreshed"),
                                                    ));
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        }),
                                    )),
                            )
                            .child(if self.running_apps.is_empty() {
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(i18n::t("Str_P4NoOtherApps"))
                                    .into_any_element()
                            } else {
                                let cur_bl: Vec<String> = self
                                    .blacklist_input
                                    .read(cx)
                                    .value()
                                    .split([',', '，', ';', '\n'])
                                    .map(dnd::normalize_process_name)
                                    .filter(|s| !s.is_empty())
                                    .collect();
                                let cur_fs_wl = self.draft.dnd_fullscreen_whitelist.clone();
                                let recent_fs_blocked = dnd::recent_fullscreen_blocked_set();
                                let view_id = cx.entity_id();
                                let list_h = ((self.running_apps.len() as f32) * 38.0 + 10.0)
                                    .min(200.0);
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(list_h))
                                    .max_h(px(200.0))
                                    .overflow_hidden()
                                    .rounded(pal.card_radius)
                                    .bg(pal.window_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .on_scroll(|_, _, cx| cx.stop_propagation())
                                    .vertical_scrollbar(self.running_apps_scroll.handle())
                                    .child(
                                        div()
                                            .id("dnd-running-apps-scroll")
                                            .size_full()
                                            .overflow_y_scroll()
                                            .track_scroll(self.running_apps_scroll.handle())
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_h_full()
                                                    .p_1()
                                                    .pr_2p5()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .on_scroll(
                                                        self.running_apps_scroll
                                                            .wheel_listener(view_id),
                                                    )
                                                    .children(
                                                        self.running_apps.iter().enumerate().map(
                                                            |(i, app)| {
                                                                let in_bl = cur_bl
                                                                    .iter()
                                                                    .any(|x| x == &app.process_name);
                                                                let in_fs_wl = cur_fs_wl
                                                                    .iter()
                                                                    .any(|x| x == &app.process_name);
                                                                let was_fs_blocked = recent_fs_blocked
                                                                    .contains(&app.process_name);
                                                                let show_fs_controls =
                                                                    in_fs_wl || was_fs_blocked;
                                                                let pname = app.process_name.clone();
                                                                let pname_fs =
                                                                    app.process_name.clone();
                                                                let show_proc_sub = !app
                                                                    .display_name
                                                                    .eq_ignore_ascii_case(
                                                                        &app.process_name,
                                                                    );
                                                                let icon_opt = self
                                                                    .running_app_icons
                                                                    .get(&app.process_name)
                                                                    .cloned();
                                                                let fallback_ch: String = app
                                                                    .display_name
                                                                    .chars()
                                                                    .next()
                                                                    .unwrap_or('A')
                                                                    .to_uppercase()
                                                                    .collect();
                                                                let hover_bg = if in_bl {
                                                                    pal.success.opacity(0.14)
                                                                } else {
                                                                    pal.accent_soft
                                                                };
                                                                let row_bg = if in_bl {
                                                                    pal.success.opacity(0.08)
                                                                } else {
                                                                    gpui::transparent_black()
                                                                };
                                                                let accent_border = pal.accent;
                                                                let group_name: SharedString =
                                                                    format!("dnd-app-row-{i}").into();

                                                                let icon_el: AnyElement =
                                                                    if let Some(render_img) = icon_opt
                                                                    {
                                                                        img(render_img)
                                                                            .w(px(22.0))
                                                                            .h(px(22.0))
                                                                            .flex_shrink_0()
                                                                            .into_any_element()
                                                                    } else {
                                                                        div()
                                                                            .w(px(22.0))
                                                                            .h(px(22.0))
                                                                            .flex_shrink_0()
                                                                            .rounded(px(5.0))
                                                                            .bg(pal.pill_bg)
                                                                            .border_1()
                                                                            .border_color(pal.divider)
                                                                            .flex()
                                                                            .items_center()
                                                                            .justify_center()
                                                                            .text_xs()
                                                                            .font_weight(
                                                                                FontWeight::SEMIBOLD,
                                                                            )
                                                                            .text_color(
                                                                                pal.text_secondary,
                                                                            )
                                                                            .child(fallback_ch)
                                                                            .into_any_element()
                                                                    };

                                                                let checkbox_el: AnyElement = if in_bl {
                                                                    div()
                                                                        .w(px(18.0))
                                                                        .h(px(18.0))
                                                                        .flex_shrink_0()
                                                                        .rounded(px(5.0))
                                                                        .bg(pal.accent)
                                                                        .border_1()
                                                                        .border_color(pal.accent)
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .text_xs()
                                                                        .font_weight(FontWeight::BOLD)
                                                                        .text_color(pal.accent_fg)
                                                                        .child("✓")
                                                                        .into_any_element()
                                                                } else {
                                                                    div()
                                                                        .w(px(18.0))
                                                                        .h(px(18.0))
                                                                        .flex_shrink_0()
                                                                        .rounded(px(5.0))
                                                                        .bg(gpui::transparent_black())
                                                                        .border_1()
                                                                        .border_color(
                                                                            pal.text_muted
                                                                                .opacity(0.65),
                                                                        )
                                                                        .group_hover(
                                                                            group_name.clone(),
                                                                            move |s| {
                                                                                s.border_color(
                                                                                    accent_border,
                                                                                )
                                                                            },
                                                                        )
                                                                        .into_any_element()
                                                                };

                                                                div()
                                                                    .id(("dnd-app-row", i))
                                                                    .group(group_name)
                                                                    .cursor_pointer()
                                                                    .w_full()
                                                                    .h(px(36.0))
                                                                    .px_2()
                                                                    .rounded(px(7.0))
                                                                    .bg(row_bg)
                                                                    .hover(move |s| s.bg(hover_bg))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .flex()
                                                                            .items_center()
                                                                            .gap_2()
                                                                            .child(icon_el)
                                                                            .child(
                                                                                div()
                                                                                    .flex_1()
                                                                                    .min_w_0()
                                                                                    .flex()
                                                                                    .items_baseline()
                                                                                    .gap_1p5()
                                                                                    .overflow_hidden()
                                                                                    .child(
                                                                                        div()
                                                                                            .min_w_0()
                                                                                            .truncate()
                                                                                            .text_sm()
                                                                                            .font_weight(
                                                                                                FontWeight::MEDIUM,
                                                                                            )
                                                                                            .text_color(
                                                                                                pal.text_primary,
                                                                                            )
                                                                                            .child(
                                                                                                app.display_name
                                                                                                    .clone(),
                                                                                            ),
                                                                                    )
                                                                                    .when(
                                                                                        show_proc_sub,
                                                                                        |el| {
                                                                                            el.child(
                                                                                                div()
                                                                                                    .flex_shrink_0()
                                                                                                    .text_xs()
                                                                                                    .text_color(
                                                                                                        pal.text_muted,
                                                                                                    )
                                                                                                    .child(
                                                                                                        app.process_name
                                                                                                            .clone(),
                                                                                                    ),
                                                                                            )
                                                                                        },
                                                                                    )
                                                                                    .when(
                                                                                        show_fs_controls,
                                                                                        |el| {
                                                                                            let (bg, border, fg, label): (
                                                                                                Hsla,
                                                                                                Hsla,
                                                                                                Hsla,
                                                                                                String,
                                                                                            ) = if in_fs_wl
                                                                                            {
                                                                                                (
                                                                                                    pal.success.opacity(0.14),
                                                                                                    pal.success.opacity(0.42),
                                                                                                    pal.success,
                                                                                                    i18n::t("Str_P4BadgeFullscreenAllowed"),
                                                                                                )
                                                                                            } else {
                                                                                                let amber: Hsla = rgb(0xD97706).into();
                                                                                                (
                                                                                                    amber.opacity(0.14),
                                                                                                    amber.opacity(0.42),
                                                                                                    amber,
                                                                                                    i18n::t("Str_P4BadgeFullscreenBlocked"),
                                                                                                )
                                                                                            };
                                                                                            el.child(
                                                                                                div()
                                                                                                    .flex_shrink_0()
                                                                                                    .px_1p5()
                                                                                                    .py_0p5()
                                                                                                    .rounded_full()
                                                                                                    .bg(bg)
                                                                                                    .border_1()
                                                                                                    .border_color(border)
                                                                                                    .text_xs()
                                                                                                    .font_weight(FontWeight::MEDIUM)
                                                                                                    .text_color(fg)
                                                                                                    .child(label),
                                                                                            )
                                                                                        },
                                                                                    ),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .flex()
                                                                            .items_center()
                                                                            .gap_2()
                                                                            .when(
                                                                                show_fs_controls,
                                                                                |el| {
                                                                                    let btn_bg = pal.pill_bg;
                                                                                    let hover_bg = pal.accent_soft;
                                                                                    let hover_fg = pal.accent;
                                                                                    let btn_label = if in_fs_wl {
                                                                                        i18n::t("Str_P4BtnRevokeFullscreen")
                                                                                    } else {
                                                                                        i18n::t("Str_P4BtnAllowFullscreen")
                                                                                    };
                                                                                    el.child(
                                                                                        div()
                                                                                            .id(("dnd-app-fs-btn", i))
                                                                                            .cursor_pointer()
                                                                                            .px_2()
                                                                                            .py_0p5()
                                                                                            .rounded(pal.pill_radius.min(px(6.0)))
                                                                                            .bg(btn_bg)
                                                                                            .border_1()
                                                                                            .border_color(pal.border)
                                                                                            .text_xs()
                                                                                            .font_weight(FontWeight::MEDIUM)
                                                                                            .text_color(pal.text_secondary)
                                                                                            .hover(move |s| {
                                                                                                s.bg(hover_bg)
                                                                                                    .text_color(hover_fg)
                                                                                            })
                                                                                            .on_mouse_down(
                                                                                                MouseButton::Left,
                                                                                                |_, _, cx| cx.stop_propagation(),
                                                                                            )
                                                                                            .on_click(cx.listener(
                                                                                                move |this, _, window, cx| {
                                                                                                    cx.stop_propagation();
                                                                                                    if let Some(pos) = this
                                                                                                        .draft
                                                                                                        .dnd_fullscreen_whitelist
                                                                                                        .iter()
                                                                                                        .position(|x| x == &pname_fs)
                                                                                                    {
                                                                                                        this.draft
                                                                                                            .dnd_fullscreen_whitelist
                                                                                                            .remove(pos);
                                                                                                    } else {
                                                                                                        this.draft
                                                                                                            .dnd_fullscreen_whitelist
                                                                                                            .push(pname_fs.clone());
                                                                                                    }
                                                                                                    this.commit_auto_save(
                                                                                                        Some(window),
                                                                                                        cx,
                                                                                                    );
                                                                                                },
                                                                                            ))
                                                                                            .child(btn_label),
                                                                                    )
                                                                                },
                                                                            )
                                                                            .when(in_bl, |el| {
                                                                                el.child(
                                                                                    div()
                                                                                        .px_1p5()
                                                                                        .py_0p5()
                                                                                        .rounded(
                                                                                            pal.pill_radius,
                                                                                        )
                                                                                        .bg(pal
                                                                                            .success
                                                                                            .opacity(
                                                                                                0.16,
                                                                                            ))
                                                                                        .border_1()
                                                                                        .border_color(
                                                                                            pal.success
                                                                                                .opacity(
                                                                                                    0.45,
                                                                                                ),
                                                                                        )
                                                                                        .text_xs()
                                                                                        .font_weight(
                                                                                            FontWeight::SEMIBOLD,
                                                                                        )
                                                                                        .text_color(
                                                                                            pal.success,
                                                                                        )
                                                                                        .child(
                                                                                            "已屏蔽",
                                                                                        ),
                                                                                )
                                                                            })
                                                                            .child(checkbox_el),
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |this, _, window, cx| {
                                                                            let mut list: Vec<
                                                                                String,
                                                                            > = this
                                                                                .blacklist_input
                                                                                .read(cx)
                                                                                .value()
                                                                                .split([
                                                                                    ',', '，', ';',
                                                                                    '\n',
                                                                                ])
                                                                                .map(
                                                                                    dnd::normalize_process_name,
                                                                                )
                                                                                .filter(|s| {
                                                                                    !s.is_empty()
                                                                                })
                                                                                .collect();
                                                                            if let Some(pos) = list
                                                                                .iter()
                                                                                .position(|x| {
                                                                                    x == &pname
                                                                                })
                                                                            {
                                                                                list.remove(pos);
                                                                            } else {
                                                                                list.push(
                                                                                    pname.clone(),
                                                                                );
                                                                            }
                                                                            let joined =
                                                                                list.join(", ");
                                                                            this.draft
                                                                                .dnd_blacklist_processes =
                                                                                list;
                                                                            this.suppress_input_dirty =
                                                                                true;
                                                                            this.blacklist_input
                                                                                .update(
                                                                                    cx,
                                                                                    |s, cx| {
                                                                                        s.set_value(
                                                                                            joined,
                                                                                            window,
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                            this.suppress_input_dirty =
                                                                                false;
                                                                            this.commit_auto_save(
                                                                                Some(window),
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                            },
                                                        ),
                                                    ),
                                            ),
                                    )
                                    .into_any_element()
                            }),
                    )
                    .into_any_element(),
            ))
            .into_any_element()
    }
}
