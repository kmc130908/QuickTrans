use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::platform::{dnd, hotkey};

use super::widgets::compact_outline_btn;
use super::SettingsWindow;

impl SettingsWindow {
    fn hotkey_hint(
        &self,
        spec: &str,
        all_specs: &[&str],
        self_idx: usize,
        cx: &mut Context<Self>,
    ) -> (String, bool) {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return ("已禁用".into(), false);
        }
        if let Ok(parsed) = hotkey::parse_hotkey(trimmed) {
            for (i, other) in all_specs.iter().enumerate() {
                if i != self_idx
                    && let Ok(op) = hotkey::parse_hotkey(other)
                    && op == parsed
                {
                    return ("与其他热键重复".into(), true);
                }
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
            self.snapshot.hotkey.clone(),
            self.snapshot.ocr_hotkey.clone(),
            self.snapshot.ocr_copy_hotkey.clone(),
            self.snapshot.replace_hotkey.clone(),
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
        let (h1_msg, h1_warn) = self.hotkey_hint(&hk1_val, &all_hks, 0, cx);
        let (h2_msg, h2_warn) = self.hotkey_hint(&hk2_val, &all_hks, 1, cx);
        let (h3_msg, h3_warn) = self.hotkey_hint(&hk3_val, &all_hks, 2, cx);
        let (h4_msg, h4_warn) = self.hotkey_hint(&hk4_val, &all_hks, 3, cx);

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
                            |this, local, _, cx| {
                                this.draft.engine = if local { "local" } else { "api" }.into();
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.draft.double_ctrl_c_enabled = *checked;
                                this.dirty = true;
                                cx.notify();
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
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(pos) = this
                                                        .draft
                                                        .quick_languages
                                                        .iter()
                                                        .position(|l| l == lang)
                                                    {
                                                        if this.draft.quick_languages.len() > 1 {
                                                            this.draft.quick_languages.remove(pos);
                                                            this.dirty = true;
                                                            cx.notify();
                                                        }
                                                    } else {
                                                        this.draft
                                                            .quick_languages
                                                            .push(lang.into());
                                                        this.dirty = true;
                                                        cx.notify();
                                                    }
                                                }))
                                        },
                                    )),
                            )
                            .child(
                                div().flex().justify_end().child(compact_outline_btn(
                                    "cfg-qlang-reset",
                                    "恢复默认",
                                    cx.listener(|this, _, _, cx| {
                                        this.draft.quick_languages =
                                            i18n::default_quick_languages_for_ui(
                                                &this.draft.ui_language,
                                            );
                                        this.dirty = true;
                                        cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.smart_join_lines = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.word_dict_enabled = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.history_enabled = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.auto_start = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.show_settings_on_startup = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.idle_memory_trim_enabled = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.dnd_fullscreen_game = *v;
                                this.dirty = true;
                                cx.notify();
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
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.dnd_fullscreen_video = *v;
                                this.dirty = true;
                                cx.notify();
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "dnd-bl",
                        "启用应用黑名单",
                        "黑名单中的进程处于前台时自动忽略翻译热键",
                        Switch::new("cfg-dnd-bl")
                            .checked(self.draft.dnd_blacklist_enabled)
                            .on_click(cx.listener(|this, v: &bool, _, cx| {
                                this.draft.dnd_blacklist_enabled = *v;
                                this.dirty = true;
                                cx.notify();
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
                                                    view.running_apps = apps;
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
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .children(self.running_apps.iter().enumerate().map(
                                        |(i, (proc_name, _title))| {
                                            let in_bl = cur_bl.iter().any(|x| x == proc_name);
                                            let pname = proc_name.clone();
                                            div()
                                                .id(("dnd-app-pill", i))
                                                .cursor_pointer()
                                                .px_2()
                                                .py_0p5()
                                                .rounded(pal.pill_radius)
                                                .text_xs()
                                                .bg(if in_bl { pal.accent } else { pal.pill_bg })
                                                .text_color(if in_bl {
                                                    pal.accent_fg
                                                } else {
                                                    pal.text_secondary
                                                })
                                                .child(proc_name.clone())
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        let mut list: Vec<String> = this
                                                            .blacklist_input
                                                            .read(cx)
                                                            .value()
                                                            .split([',', '，', ';', '\n'])
                                                            .map(dnd::normalize_process_name)
                                                            .filter(|s| !s.is_empty())
                                                            .collect();
                                                        if let Some(pos) =
                                                            list.iter().position(|x| x == &pname)
                                                        {
                                                            list.remove(pos);
                                                        } else {
                                                            list.push(pname.clone());
                                                        }
                                                        let joined = list.join(", ");
                                                        this.draft.dnd_blacklist_processes = list;
                                                        this.suppress_input_dirty = true;
                                                        this.blacklist_input.update(cx, |s, cx| {
                                                            s.set_value(joined, window, cx);
                                                        });
                                                        this.suppress_input_dirty = false;
                                                        this.dirty = true;
                                                        cx.notify();
                                                    },
                                                ))
                                        },
                                    ))
                                    .into_any_element()
                            }),
                    )
                    .into_any_element(),
            ))
            .into_any_element()
    }
}
