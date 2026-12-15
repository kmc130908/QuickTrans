use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::platform::speech;
use crate::win_bridge::{ComponentTab, NativeEvent};

use super::widgets::{
    compact_outline_btn, open_dir_in_explorer, open_external_url, render_list_item_card,
    render_model_list_frame, toolbar_outline_btn, toolbar_primary_btn,
};
use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn render_page_ocr_tts(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vision_takeover =
            !self.draft.engine.eq_ignore_ascii_case("api") && self.draft.is_vision_work_mode();
        let selected_ocr_name = self.draft.selected_ocr_model.clone();
        let ocr_models = self.ocr_models.clone();
        let ocr_count = ocr_models.len();
        let active_tts_lang = self.tts_selected_lang.clone();

        let ocr_items: Vec<AnyElement> = ocr_models
            .into_iter()
            .enumerate()
            .map(|(idx, m)| {
                let is_active = if selected_ocr_name.is_empty() {
                    idx == 0
                } else {
                    m.display_name.eq_ignore_ascii_case(&selected_ocr_name)
                };
                let m_name = m.display_name.clone();
                let m_hide = m.display_name.clone();
                let subtitle = format!(
                    "{}{}",
                    m.size_text(),
                    if m.has_cls() { " · 方向分类" } else { "" }
                );
                let use_btn = Button::new(("ocr-use", idx))
                    .xsmall()
                    .primary()
                    .label(if is_active { "当前使用" } else { "选用" })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.draft.selected_ocr_model = m_name.clone();
                        this.status_hint = Some(SharedString::from(i18n::format(
                            "Str_MsgOcrUsedFmt",
                            &[&m_name],
                        )));
                        this.commit_auto_save(Some(window), cx);
                    }))
                    .into_any_element();
                let hide_btn = Button::new(("ocr-hide", idx))
                    .xsmall()
                    .ghost()
                    .label(i18n::t("Str_Remove"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this
                            .draft
                            .hidden_ocr_models
                            .iter()
                            .any(|x| x.eq_ignore_ascii_case(&m_hide))
                        {
                            this.draft.hidden_ocr_models.push(m_hide.clone());
                        }
                        this.rescan_models_keep_hidden();
                        this.status_hint = Some(SharedString::from(i18n::format(
                            "Str_MsgRemovedOcrFmt",
                            &[&m_hide],
                        )));
                        this.commit_auto_save(None, cx);
                    }))
                    .into_any_element();

                render_list_item_card(
                    ("ocr-model-row", idx),
                    is_active,
                    m.display_name.clone(),
                    Some(SharedString::from(subtitle)),
                    vec![use_btn, hide_btn],
                    pal,
                )
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(pal.row_gap)
            .child(self.render_card(
                &i18n::t("Str_P1SecOcr"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row_with_status(
                        "ocr-mode",
                        i18n::t("Str_P1LblOcrMode"),
                        "系统 OCR 无需下载模型；智能模式识别失败时自动切换离线 PP-OCR",
                        if vision_takeover {
                            Some((
                                SharedString::from(
                                    "当前处于视觉一体模式：截图翻译已由视觉模型接管（纯 OCR 复制仍使用此处设置）",
                                ),
                                false,
                            ))
                        } else {
                            None
                        },
                        Self::render_select_box(&self.ocr_mode_select, 220.0, vision_takeover),
                        pal,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2p5()
                            .py_1p5()
                            .rounded(pal.card_radius)
                            .bg(pal.pill_bg)
                            .border_1()
                            .border_color(pal.divider)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .line_height(relative(1.45))
                                    .child("Windows 自带 OCR 适合清晰常规文字；遇到游戏界面、漫画、艺术字、复杂背景或缺少系统语言包时，推荐下载离线 PP-OCR（纯 CPU 秒出，识别率提升明显）。"),
                            )
                            .when(ocr_count == 0, |el| {
                                el.child(
                                    Button::new("ocr-tip-goto-download")
                                        .xsmall()
                                        .primary()
                                        .label("去下载 →")
                                        .on_click(cx.listener(|this, _, _, _| {
                                            let _ = this.rt.native_tx.try_send(
                                                NativeEvent::OpenComponents(Some(ComponentTab::OcrModel)),
                                            );
                                        })),
                                )
                            }),
                    )
                    .child(self.render_row(
                        "ocr-idle",
                        "离线 OCR 闲置退出",
                        "离线 OCR 使用 CPU 运行，闲置后自动退出以释放内存",
                        Self::render_select_box(&self.ocr_idle_select, 220.0, false),
                        pal,
                    ))
                    .child(self.render_row(
                        "ocr-cls",
                        "竖排文字方向分类",
                        "启用文字方向分类模型，提升竖排或旋转文字的识别准确率",
                        Switch::new("ocr-cls-sw")
                            .checked(self.draft.ocr_use_cls)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.ocr_use_cls = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "ocr-toast",
                        "纯 OCR 复制完成提示",
                        "截图纯 OCR 复制到剪贴板后，在屏幕上方弹出简短提示",
                        Switch::new("ocr-toast-sw")
                            .checked(self.draft.ocr_copy_toast_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.ocr_copy_toast_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .when(self.draft.ocr_copy_toast_enabled, |el| {
                        el.child(self.render_row(
                            "ocr-toast-sec",
                            i18n::t("Str_P0OcrCopyToast"),
                            "纯 OCR 复制提示的停留时长",
                            Self::render_select_box(&self.ocr_toast_sec_select, 220.0, false),
                            pal,
                        ))
                    })
                    .child(self.render_row(
                        "ocr-join",
                        "纯 OCR 复制合并换行",
                        "将识别出的多行文字自动合并为连续段落后再写入剪贴板",
                        Switch::new("ocr-join-sw")
                            .checked(self.draft.ocr_copy_join_lines)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.ocr_copy_join_lines = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "ocr-hist",
                        i18n::t("Str_P0OcrCopyHistory"),
                        "将截图纯 OCR 识别的文本同步保存到历史记录中",
                        Switch::new("ocr-copy-hist-sw")
                            .checked(self.draft.ocr_copy_history_enabled)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.ocr_copy_history_enabled = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .into_any_element(),
            ))
            .child(self.render_card(
                &format!("{} (ocr-models)", i18n::t("Str_SecOcrModels")),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(i18n::t("Str_P1SortLabel")),
                                    )
                                    .child(Self::render_select_box(
                                        &self.ocr_model_sort_select,
                                        150.0,
                                        false,
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(format!("共 {} 套", ocr_count)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .child(toolbar_outline_btn(
                                        "ocr-open-dir",
                                        i18n::t("Str_BtnOpenModelDir"),
                                        cx.listener(|this, _, _, _| {
                                            open_dir_in_explorer(
                                                &this.rt.base_dir.join("ocr-models"),
                                            );
                                        }),
                                    ))
                                    .child(toolbar_outline_btn(
                                        "ocr-refresh",
                                        "刷新扫描",
                                        cx.listener(|this, _, _, cx| {
                                            this.refresh_models(cx);
                                        }),
                                    ))
                                    .child(toolbar_primary_btn(
                                        "ocr-open-dl",
                                        "下载 OCR 模型",
                                        cx.listener(|this, _, _, _| {
                                            let _ = this.rt.native_tx.try_send(
                                                NativeEvent::OpenComponents(Some(
                                                    ComponentTab::OcrModel,
                                                )),
                                            );
                                        }),
                                    )),
                            ),
                    )
                    .child(render_model_list_frame(
                        "ocr-models-scroll",
                        200.0,
                        &self.ocr_list_scroll,
                        cx.entity_id(),
                        i18n::t("Str_OcrEmptyTitle"),
                        ocr_items,
                        pal,
                    ))
                    .into_any_element(),
            ))
            .child(self.render_card(
                &i18n::t("Str_P5SecTts"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "tts-enable",
                        i18n::t("Str_P5TtsEnable"),
                        "在翻译浮窗中显示朗读按钮，支持使用系统语音朗读原文和译文",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Switch::new("tts-en")
                                    .checked(self.draft.tts_enabled)
                                    .on_click(cx.listener(|this, v: &bool, window, cx| {
                                        this.draft.tts_enabled = *v;
                                        this.commit_auto_save(Some(window), cx);
                                    })),
                            )
                            .child({
                                let preview_lang = active_tts_lang.clone();
                                compact_outline_btn(
                                    "tts-test-cur",
                                    format!("试听 ({})", preview_lang.to_uppercase()),
                                    cx.listener(move |this, _, _, _| {
                                        let v = this.draft.get_tts_voice(&preview_lang).to_string();
                                        let sample = match preview_lang.as_str() {
                                            "zh" => "你好，这是 QuickTrans 语音朗读测试。",
                                            "ja" => "こんにちは、QuickTrans の音声テストです。",
                                            "ko" => "안녕하세요, QuickTrans 음성 테스트입니다.",
                                            "fr" => "Bonjour, ceci est un test vocal QuickTrans.",
                                            "de" => "Hallo, dies ist ein QuickTrans Sprachtest.",
                                            "es" => "Hola, esta es una prueba de voz de QuickTrans.",
                                            "ru" => "Привет, это тест голоса QuickTrans.",
                                            _ => "Hello, this is QuickTrans speech preview.",
                                        };
                                        speech::speak_async_for_lang(
                                            sample.into(),
                                            preview_lang.clone(),
                                            v,
                                            this.draft.get_tts_voice("en").to_string(),
                                            this.draft.tts_rate_percent,
                                            |_| {},
                                        );
                                    }),
                                )
                            })
                            .child(compact_outline_btn(
                                "tts-sys-settings",
                                i18n::t("Str_P5BtnWinSpeech"),
                                cx.listener(|_, _, _, _| {
                                    use std::os::windows::process::CommandExt;
                                    let _ = std::process::Command::new("cmd")
                                        .args(["/C", "start", "", "ms-settings:speech"])
                                        .creation_flags(0x0800_0000)
                                        .spawn();
                                }),
                            ))
                            .child({
                                let narrator_tip =
                                    SharedString::from(i18n::t("Str_Tip_NarratorNaturalVoice"));
                                div()
                                    .id("tts-narrator-settings-wrap")
                                    .child(compact_outline_btn(
                                        "tts-narrator-settings",
                                        i18n::t("Str_P5BtnNarratorSettings"),
                                        cx.listener(|_, _, _, _| {
                                            use std::os::windows::process::CommandExt;
                                            let _ = std::process::Command::new("cmd")
                                                .args([
                                                    "/C",
                                                    "start",
                                                    "",
                                                    "ms-settings:easeofaccess-narrator",
                                                ])
                                                .creation_flags(0x0800_0000)
                                                .spawn();
                                        }),
                                    ))
                                    .tooltip(move |window, cx| {
                                        let text = narrator_tip.clone();
                                        Tooltip::element(move |_, _| {
                                            div()
                                                .max_w(px(340.0))
                                                .whitespace_normal()
                                                .text_xs()
                                                .line_height(relative(1.45))
                                                .child(text.clone())
                                        })
                                        .build(window, cx)
                                    })
                            })
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_slider_row(
                        "tts-rate",
                        "朗读语速",
                        "0%",
                        "调节语音朗读速度，范围 -50% 到 +100%",
                        &self.tts_rate_slider,
                        &self.tts_rate_input,
                        "%",
                        pal,
                    ))
                    .child(self.render_row_with_status(
                        "tts-natural-only",
                        i18n::t("Str_P5TtsNaturalOnly"),
                        i18n::t("Str_Tip_TtsNaturalOnly"),
                        if self.draft.tts_natural_only && self.tts_natural_fallback_notice {
                            Some((
                                SharedString::from(i18n::t("Str_P5TtsNaturalFallbackHint")),
                                false,
                            ))
                        } else {
                            None
                        },
                        Switch::new("tts-natural-only-sw")
                            .checked(self.draft.tts_natural_only)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.tts_natural_only = *v;
                                this.sync_tts_voice_select(true, window, cx);
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "tts-lang",
                        "朗读语种",
                        "按语种分别指定对应的系统语音音色",
                        Self::render_select_box(&self.tts_lang_select, 220.0, false),
                        pal,
                    ))
                    .child(self.render_row(
                        "tts-voice",
                        "系统音色",
                        "如缺少所需语种音色，可点击「系统语音设置」安装语音包",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Self::render_select_box_with_menu_width(
                                &self.tts_voice_select,
                                320.0,
                                400.0,
                                self.voices.is_empty(),
                            ))
                            .child(compact_outline_btn(
                                "tts-refresh-voices",
                                if self.voices_refreshing {
                                    i18n::t("Str_P5BtnRefreshingVoices")
                                } else {
                                    i18n::t("Str_P5BtnRefreshVoices")
                                },
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_voices(cx);
                                }),
                            ))
                            .into_any_element(),
                        pal,
                    ))
                    .child({
                        let hover_bg = pal.accent_soft;
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .mt_1()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .bg(pal.card_elevated_bg)
                            .border_1()
                            .border_color(pal.border)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .line_height(relative(1.45))
                                    .whitespace_normal()
                                    .child(i18n::t("Str_P5NaturalVoiceGuide")),
                            )
                            .child(
                                div()
                                    .id("tts-natural-voice-link")
                                    .cursor_pointer()
                                    .self_start()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(5.0))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .hover(move |s| s.bg(hover_bg))
                                    .child("GitHub: NaturalVoiceSAPIAdapter →")
                                    .on_click(|_, _, _| {
                                        open_external_url(
                                            "https://github.com/gexgd0419/NaturalVoiceSAPIAdapter",
                                        );
                                    }),
                            )
                    })
                    .into_any_element(),
            ))
            .into_any_element()
    }
}
