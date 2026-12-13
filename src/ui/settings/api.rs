use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::config::ApiProfile;
use crate::core::i18n;
use crate::engine::translator::{self, TranslateEvent};

use super::widgets::{
    compact_outline_btn, open_external_url, render_list_item_card, toolbar_outline_btn,
    toolbar_primary_btn,
};
use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn render_page_api(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cur_type = match self.draft.api_type.to_ascii_lowercase().as_str() {
            "baidu" => 1,
            "youdao" => 2,
            "google" => 3,
            _ => 0,
        };
        let (guide_label, guide_url, guide_hint) = match cur_type {
            1 => (
                Some(i18n::t("Str_P2HelpBaidu")),
                "https://fanyi-api.baidu.com/product/11",
                i18n::t("Str_P2HintBaidu"),
            ),
            2 => (
                Some(i18n::t("Str_P2HelpYoudao")),
                "https://ai.youdao.com/console/#/service-singleton/text-translation",
                i18n::t("Str_P2HintYoudao"),
            ),
            3 => (None, "", i18n::t("Str_P2HintGoogle")),
            _ => (
                Some(i18n::t("Str_P2HelpOpenAi")),
                "https://platform.openai.com/api-keys",
                i18n::t("Str_P2HintOpenAi"),
            ),
        };
        let profiles = self.draft.api_profiles.clone();
        let active_name = self.draft.active_profile.clone();

        div()
            .flex()
            .flex_col()
            .gap(pal.row_gap)
            .child(self.render_card(
                &i18n::t("Str_P2Header"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "api-type",
                        i18n::t("Str_P2LblType"),
                        i18n::t("Str_P2TypeOpenAi"),
                        Self::render_select_box(&self.api_type_select, 280.0, false),
                        pal,
                    ))
                    .child(self.render_row(
                        "api-name",
                        "配置名称",
                        "用于保存多套接口并快速切换",
                        div()
                            .w(px(280.0))
                            .child(Input::new(&self.api_profile_name))
                            .into_any_element(),
                        pal,
                    ))
                    .when(cur_type == 0, |el| {
                        el.child(self.render_row(
                            "api-url",
                            "Base URL",
                            "例如 https://api.deepseek.com/v1",
                            div()
                                .w(px(280.0))
                                .child(Input::new(&self.api_base_url))
                                .into_any_element(),
                            pal,
                        ))
                        .child(self.render_row(
                            "api-model",
                            "模型名称",
                            "例如 deepseek-chat / gpt-4o-mini",
                            div()
                                .w(px(280.0))
                                .child(Input::new(&self.api_model))
                                .into_any_element(),
                            pal,
                        ))
                    })
                    .when(cur_type != 3, |el| {
                        el.child(self.render_row(
                            "api-key",
                            "API Key",
                            if cur_type == 0 {
                                i18n::t("Str_Tip_ApiKeyOpenAi")
                            } else {
                                i18n::t("Str_Tip_ApiKeyPair")
                            },
                            div()
                                .w(px(280.0))
                                .child(Input::new(&self.api_key).mask_toggle())
                                .into_any_element(),
                            pal,
                        ))
                    })
                    .child(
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
                            .when_some(guide_label, |box_el, label| {
                                let hover_bg = pal.accent_soft;
                                box_el.child(
                                    div()
                                        .id("api-key-guide-link")
                                        .cursor_pointer()
                                        .self_start()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(5.0))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .hover(move |s| s.bg(hover_bg))
                                        .child(label)
                                        .on_click(move |_, _, _| {
                                            open_external_url(guide_url);
                                        }),
                                )
                            })
                            .when(cur_type == 0, |box_el| {
                                const PRESETS: [(&str, &str, &str); 4] = [
                                    ("DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
                                    ("智谱 AI", "https://open.bigmodel.cn/api/paas/v4", "glm-4-flash"),
                                    (
                                        "通义千问",
                                        "https://dashscope.aliyuncs.com/compatible-mode/v1",
                                        "qwen-turbo",
                                    ),
                                    ("OpenAI", "https://api.openai.com/v1", "gpt-4o-mini"),
                                ];
                                let hover_bg = pal.accent_soft;
                                box_el
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(i18n::t("Str_P2PresetRefHeader")),
                                    )
                                    .children(PRESETS.into_iter().enumerate().map(
                                        |(idx, (vendor, url, model))| {
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .py_0p5()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .items_center()
                                                        .flex_wrap()
                                                        .gap_1p5()
                                                        .text_xs()
                                                        .child(
                                                            div()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(pal.text_primary)
                                                                .child(format!("{vendor}：")),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("api-ref-url", idx))
                                                                .cursor_pointer()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded(px(4.0))
                                                                .bg(pal.pill_bg)
                                                                .text_color(pal.text_secondary)
                                                                .hover(move |s| {
                                                                    s.bg(hover_bg)
                                                                        .text_color(pal.accent)
                                                                })
                                                                .child(url)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.write_to_clipboard(
                                                                            ClipboardItem::new_string(
                                                                                url.to_string(),
                                                                            ),
                                                                        );
                                                                        this.show_capsule_toast(
                                                                            i18n::format(
                                                                                "Str_MsgCopiedTextFmt",
                                                                                &[url],
                                                                            ),
                                                                            false,
                                                                            2200,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("api-ref-model", idx))
                                                                .cursor_pointer()
                                                                .px_1p5()
                                                                .py_0p5()
                                                                .rounded(px(4.0))
                                                                .bg(pal.pill_bg)
                                                                .text_color(pal.text_secondary)
                                                                .hover(move |s| {
                                                                    s.bg(hover_bg)
                                                                        .text_color(pal.accent)
                                                                })
                                                                .child(model)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.write_to_clipboard(
                                                                            ClipboardItem::new_string(
                                                                                model.to_string(),
                                                                            ),
                                                                        );
                                                                        this.show_capsule_toast(
                                                                            i18n::format(
                                                                                "Str_MsgCopiedTextFmt",
                                                                                &[model],
                                                                            ),
                                                                            false,
                                                                            2200,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(compact_outline_btn(
                                                    ("api-fill-preset", idx),
                                                    i18n::t("Str_P2BtnFillPreset"),
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.draft.api_base_url = url.to_string();
                                                        this.draft.api_model = model.to_string();
                                                        this.suppress_input_dirty = true;
                                                        this.api_base_url.update(cx, |s, cx| {
                                                            s.set_value(
                                                                url.to_string(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                        this.api_model.update(cx, |s, cx| {
                                                            s.set_value(
                                                                model.to_string(),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                        this.suppress_input_dirty = false;
                                                        this.dirty = true;
                                                        this.show_capsule_toast(
                                                            i18n::format(
                                                                "Str_MsgFilledPresetFmt",
                                                                &[vendor],
                                                            ),
                                                            false,
                                                            2400,
                                                            cx,
                                                        );
                                                    }),
                                                ))
                                        },
                                    ))
                            })
                            .when(cur_type != 0, |box_el| {
                                box_el.child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_muted)
                                        .line_height(relative(1.45))
                                        .whitespace_normal()
                                        .child(guide_hint),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pt_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(pal.accent)
                                    .whitespace_normal()
                                    .child(self.api_test_status.clone().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        toolbar_outline_btn(
                                            "api-test-conn",
                                            if self.api_testing {
                                                "测试中…"
                                            } else {
                                                "测试连通性"
                                            },
                                            cx.listener(|this, _, _, cx| {
                                                if this.api_testing {
                                                    return;
                                                }
                                                this.pull_inputs_into_draft(cx);
                                                let mut test_cfg = this.draft.clone();
                                                test_cfg.engine = "api".into();
                                                this.api_testing = true;
                                                this.api_test_status =
                                                    Some("正在测试接口连通性…".into());
                                                cx.notify();

                                                let rt = this.rt.clone();
                                                let (tx, rx) = async_channel::bounded::<
                                                    Result<(String, u128), String>,
                                                >(1);
                                                rt.tokio.spawn(async move {
                                                    let started = Instant::now();
                                                    let (ev_tx, mut ev_rx) =
                                                        tokio::sync::mpsc::unbounded_channel();
                                                    translator::run_translate(
                                                        "Hello".to_string(),
                                                        test_cfg,
                                                        String::new(),
                                                        "简体中文".to_string(),
                                                        "translate".to_string(),
                                                        false,
                                                        ev_tx,
                                                    )
                                                    .await;
                                                    let mut out = String::new();
                                                    let mut err: Option<String> = None;
                                                    while let Some(ev) = ev_rx.recv().await {
                                                        match ev {
                                                            TranslateEvent::Chunk(c) => {
                                                                out.push_str(&c)
                                                            }
                                                            TranslateEvent::Error(e) => {
                                                                err = Some(e)
                                                            }
                                                            TranslateEvent::Done => break,
                                                            _ => {}
                                                        }
                                                    }
                                                    let ms = started.elapsed().as_millis();
                                                    let res = if let Some(e) = err {
                                                        Err(e)
                                                    } else if out.trim().is_empty() {
                                                        Err(i18n::t("Str_PopupEmptyResult"))
                                                    } else {
                                                        Ok((out.trim().to_string(), ms))
                                                    };
                                                    let _ = tx.send(res).await;
                                                });
                                                cx.spawn(async move |this, cx| {
                                                    if let Ok(res) = rx.recv().await {
                                                        let _ = this.update(cx, |view, cx| {
                                                            view.api_testing = false;
                                                            view.api_test_status =
                                                                Some(match res {
                                                                    Ok((txt, ms)) => {
                                                                        SharedString::from(format!(
                                                                            "✓ 连通成功 ({ms} ms)：{txt}"
                                                                        ))
                                                                    }
                                                                    Err(e) => SharedString::from(
                                                                        format!("✗ 连接失败：{e}"),
                                                                    ),
                                                                });
                                                            cx.notify();
                                                        });
                                                    }
                                                })
                                                .detach();
                                            }),
                                        )
                                        .disabled(self.api_testing),
                                    )
                                    .child(toolbar_primary_btn(
                                        "api-save-profile",
                                        "保存为接口配置",
                                        cx.listener(|this, _, _, cx| {
                                            this.pull_inputs_into_draft(cx);
                                            let name = this
                                                .api_profile_name
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .to_string();
                                            let name = if name.is_empty() {
                                                i18n::t("Str_P2DefaultProfileName")
                                            } else {
                                                name
                                            };
                                            let prof = ApiProfile {
                                                name: name.clone(),
                                                api_type: this.draft.api_type.clone(),
                                                base_url: this.draft.api_base_url.clone(),
                                                api_key: this.draft.api_key.clone(),
                                                model: this.draft.api_model.clone(),
                                            };
                                            if let Some(ex) = this
                                                .draft
                                                .api_profiles
                                                .iter_mut()
                                                .find(|p| p.name == name)
                                            {
                                                *ex = prof;
                                            } else {
                                                this.draft.api_profiles.push(prof);
                                            }
                                            this.draft.active_profile = name;
                                            this.draft.sync_active_profile_to_top_level();
                                            this.dirty = true;
                                            this.status_hint = Some(
                                                "已更新接口配置列表，点击底部「保存」生效".into(),
                                            );
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    .into_any_element(),
            ))
            .child(self.render_card(
                &i18n::t("Str_SecSavedProfiles"),
                pal,
                if profiles.is_empty() {
                    div()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child("尚未保存接口配置，可在上方填写后点击「保存为接口配置」。")
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(profiles.into_iter().enumerate().map(|(idx, prof)| {
                            let is_active = prof.name == active_name;
                            let name_use = prof.name.clone();
                            let name_del = prof.name.clone();
                            let subtitle = if prof.model.trim().is_empty() {
                                prof.base_url.trim().to_string()
                            } else if prof.base_url.trim().is_empty() {
                                prof.model.trim().to_string()
                            } else {
                                format!("{} · {}", prof.model.trim(), prof.base_url.trim())
                            };
                            let use_btn = compact_outline_btn(
                                ("prof-use", idx),
                                if is_active { "当前" } else { "切换" },
                                cx.listener(move |this, _, window, cx| {
                                    this.draft.active_profile = name_use.clone();
                                    this.draft.sync_active_profile_to_top_level();
                                    this.sync_api_inputs(window, cx);
                                    this.dirty = true;
                                    cx.notify();
                                }),
                            )
                            .into_any_element();
                            let del_btn = Button::new(("prof-del", idx))
                                .xsmall()
                                .ghost()
                                .label("删除")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.draft.api_profiles.retain(|p| p.name != name_del);
                                    // P0-8: 删最后一个配置必须同时清空顶层字段与 4 个 API InputState（防回退 §6.7）
                                    if this.draft.api_profiles.is_empty() {
                                        this.draft.active_profile.clear();
                                        this.draft.api_type = "openai".into();
                                        this.draft.api_base_url.clear();
                                        this.draft.api_key.clear();
                                        this.draft.api_model.clear();
                                        this.sync_api_inputs(window, cx);
                                    } else if this.draft.active_profile == name_del {
                                        this.draft.active_profile =
                                            this.draft.api_profiles[0].name.clone();
                                        this.draft.sync_active_profile_to_top_level();
                                        this.sync_api_inputs(window, cx);
                                    }
                                    this.dirty = true;
                                    cx.notify();
                                }))
                                .into_any_element();

                            render_list_item_card(
                                ("prof-row", idx),
                                is_active,
                                format!("{} ({})", prof.name, prof.api_type.to_uppercase()),
                                (!subtitle.is_empty()).then(|| SharedString::from(subtitle)),
                                vec![use_btn, del_btn],
                                pal,
                            )
                        }))
                        .into_any_element()
                },
            ))
            .into_any_element()
    }
}
