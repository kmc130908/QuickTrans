use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::engine::gguf;
use crate::win_bridge::{ComponentTab, NativeEvent};

use super::widgets::{
    compact_outline_btn, open_dir_in_explorer, render_list_item_card, render_model_list_frame,
    toolbar_outline_btn, toolbar_primary_btn,
};
use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn render_page_engine(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_vision = self.draft.is_vision_work_mode();
        let active_policy = if is_vision {
            &self.draft.vision_unload_policy
        } else {
            &self.draft.unload_policy
        };
        let is_after_minutes = active_policy == "afterMinutes";
        let is_cpu_variant = self.draft.engine_variant.eq_ignore_ascii_case("cpu");
        let hidden_count = if is_vision {
            self.draft.hidden_vision_models.len()
        } else {
            self.draft.hidden_text_models.len()
        };

        let gpu_status = if !self.rt.engine.engine_ready() {
            Some((
                SharedString::from("未检测到推理引擎，请前往组件下载中心安装"),
                true,
            ))
        } else {
            None
        };

        let models = if is_vision {
            &self.vision_models
        } else {
            &self.text_models
        };
        let selected_name = self.draft.active_local_model_name().to_string();

        let model_items: Vec<AnyElement> = models
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let is_active = m.display_name.eq_ignore_ascii_case(&selected_name);
                let m_name = m.display_name.clone();
                let m_hide = m.display_name.clone();
                let subtitle = format!(
                    "{} · {}{}",
                    m.size_text(),
                    if m.quant.is_empty() {
                        "GGUF"
                    } else {
                        m.quant.as_str()
                    },
                    if m.has_vision() {
                        format!(" · +{}", m.mmproj_file_name())
                    } else {
                        String::new()
                    }
                );
                let use_btn = Button::new(("model-use", idx))
                    .xsmall()
                    .primary()
                    .label(if is_active { "当前使用" } else { "选用" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match this.rt.switch_model_instant(&m_name, is_vision) {
                            Ok(_) => {
                                if is_vision {
                                    this.draft.selected_vision_model = m_name.clone();
                                } else {
                                    this.draft.selected_model = m_name.clone();
                                }
                                this.draft.engine = "local".into();
                                this.draft.local_work_mode =
                                    if is_vision { "vision" } else { "text_ocr" }.into();
                                this.status_hint =
                                    Some(SharedString::from(format!("已切换至 {m_name}")));
                                this.mark_external_saved(cx);
                            }
                            Err(err) => {
                                this.mark_save_failed(err, cx);
                            }
                        }
                    }))
                    .into_any_element();
                let hide_btn = Button::new(("model-hide", idx))
                    .xsmall()
                    .ghost()
                    .label(i18n::t("Str_Remove"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_vision {
                            if !this
                                .draft
                                .hidden_vision_models
                                .iter()
                                .any(|x| x.eq_ignore_ascii_case(&m_hide))
                            {
                                this.draft.hidden_vision_models.push(m_hide.clone());
                            }
                        } else if !this
                            .draft
                            .hidden_text_models
                            .iter()
                            .any(|x| x.eq_ignore_ascii_case(&m_hide))
                        {
                            this.draft.hidden_text_models.push(m_hide.clone());
                        }
                        this.rescan_models_keep_hidden();
                        this.status_hint = Some(SharedString::from(i18n::format(
                            "Str_MsgRemovedModelFmt",
                            &[&m_hide],
                        )));
                        this.commit_auto_save(None, cx);
                    }))
                    .into_any_element();

                render_list_item_card(
                    ("model-row", idx),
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
                &i18n::t("Str_P1SecWorkMode"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.render_row(
                        "eng-variant",
                        i18n::t("Str_P1LblVariant"),
                        i18n::t("Str_Tip_Variant"),
                        self.render_pill_group(
                            "eng-variant-pill",
                            &[(false, "Vulkan / GPU"), (true, "CPU")],
                            is_cpu_variant,
                            pal,
                            |this, cpu, window, cx| {
                                this.draft.engine_variant =
                                    if cpu { "cpu" } else { "vulkan" }.into();
                                this.commit_auto_save(Some(window), cx);
                            },
                            cx,
                        ),
                        pal,
                    ))
                    .child(self.render_row_with_status(
                        "eng-gpu",
                        "GPU 硬件加速",
                        "启用 Vulkan/CUDA 加速推理，可点击右侧探测当前可用显卡",
                        gpu_status,
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Switch::new("eng-use-gpu")
                                    .checked(self.draft.use_gpu)
                                    .on_click(cx.listener(|this, v: &bool, window, cx| {
                                        this.draft.use_gpu = *v;
                                        this.commit_auto_save(Some(window), cx);
                                    })),
                            )
                            .child(compact_outline_btn(
                                "eng-probe-gpu",
                                if self.gpu_probing {
                                    "探测中…"
                                } else {
                                    "探测显卡"
                                },
                                cx.listener(|this, _, _, cx| {
                                    if this.gpu_probing {
                                        return;
                                    }
                                    this.gpu_probing = true;
                                    cx.notify();
                                    let engine = this.rt.engine.clone();
                                    cx.spawn(async move |this, cx| {
                                        let res = cx
                                            .background_executor()
                                            .spawn(async move { engine.probe_gpu() })
                                            .await;
                                        let _ = this.update(cx, |view, cx| {
                                            view.gpu_probing = false;
                                            let msg = if res.ok {
                                                let dev = res.device_name.trim();
                                                if dev
                                                    .to_ascii_lowercase()
                                                    .starts_with(&res.backend.to_ascii_lowercase())
                                                {
                                                    dev.to_string()
                                                } else {
                                                    format!("{} · {}", res.backend, dev)
                                                }
                                            } else {
                                                format!("{} · {}", res.backend, res.device_name)
                                            };
                                            view.show_capsule_toast(msg, !res.ok, 2800, cx);
                                        });
                                    })
                                    .detach();
                                }),
                            ))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "eng-workmode",
                        "本地工作模式",
                        "纯文本+OCR 显存占用更低更稳定；视觉一体由多模态模型直接识图直译",
                        self.render_pill_group(
                            "eng-workmode-pill",
                            &[(false, "纯文本 + OCR"), (true, "视觉一体模型")],
                            is_vision,
                            pal,
                            |this, vis, window, cx| {
                                this.draft.local_work_mode =
                                    if vis { "vision" } else { "text_ocr" }.into();
                                this.sync_engine_mode_selects(window, cx);
                                this.commit_auto_save(Some(window), cx);
                            },
                            cx,
                        ),
                        pal,
                    ))
                    .child(self.render_row(
                        "eng-prewarm",
                        i18n::t("Str_P1Prewarm"),
                        i18n::t("Str_Tip_Prewarm"),
                        Switch::new("eng-prewarm-sw")
                            .checked(self.draft.prewarm_model)
                            .on_click(cx.listener(|this, v: &bool, window, cx| {
                                this.draft.prewarm_model = *v;
                                this.commit_auto_save(Some(window), cx);
                            }))
                            .into_any_element(),
                        pal,
                    ))
                    .child(self.render_row(
                        "eng-unload-policy",
                        if is_vision {
                            i18n::t("Str_P1LblVisionUnload")
                        } else {
                            i18n::t("Str_P1LblTransUnload")
                        },
                        "关闭浮窗或闲置后自动释放显存，下次翻译时按需重新加载",
                        Self::render_select_box(&self.unload_policy_select, 200.0, false),
                        pal,
                    ))
                    .when(is_after_minutes, |el| {
                        el.child(self.render_row(
                            "eng-unload-secs",
                            i18n::t("Str_P1SubUnload"),
                            i18n::t("Str_Tip_Unload"),
                            Self::render_select_box(&self.unload_seconds_select, 200.0, false),
                            pal,
                        ))
                        .child(self.render_row(
                            "eng-unload-toast",
                            i18n::t("Str_P1UnloadToast"),
                            i18n::t("Str_P1UnloadToastHint"),
                            Switch::new("eng-unload-toast-sw")
                                .checked(self.draft.model_unload_toast_enabled)
                                .on_click(cx.listener(|this, v: &bool, window, cx| {
                                    this.draft.model_unload_toast_enabled = *v;
                                    this.commit_auto_save(Some(window), cx);
                                }))
                                .into_any_element(),
                            pal,
                        ))
                    })
                    .when(is_after_minutes && self.draft.model_unload_toast_enabled, |el| {
                        el.child(self.render_row(
                            "eng-unload-toast-sec",
                            "卸载提示显示时长",
                            "模型自动释放显存后，桌面提示胶囊的停留时间",
                            Self::render_select_box(&self.unload_toast_sec_select, 200.0, false),
                            pal,
                        ))
                    })
                    .into_any_element(),
            ))
            .child(self.render_card(
                &if is_vision {
                    format!("{} (vision-models)", i18n::t("Str_SecVisionModels"))
                } else {
                    format!("{} (text-models)", i18n::t("Str_SecTextModels"))
                },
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
                                        &self.model_sort_select,
                                        150.0,
                                        false,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .when(!is_vision, |row| {
                                        row.child(toolbar_outline_btn(
                                            "eng-autodiscover",
                                            i18n::t("Str_P1AutoScan"),
                                            cx.listener(|this, _, _, cx| {
                                                let base_dir = this.rt.base_dir.clone();
                                                cx.spawn(async move |this, cx| {
                                                    let found = cx
                                                        .background_executor()
                                                        .spawn(async move {
                                                            gguf::discover_common_model_files(
                                                                &base_dir,
                                                            )
                                                        })
                                                        .await;
                                                    let _ = this.update(cx, |view, cx| {
                                                        let mut added = 0usize;
                                                        for path in found {
                                                            let s =
                                                                path.to_string_lossy().to_string();
                                                            if !view
                                                                .draft
                                                                .custom_model_paths
                                                                .iter()
                                                                .any(|p| {
                                                                    p.eq_ignore_ascii_case(&s)
                                                                })
                                                            {
                                                                view.draft
                                                                    .custom_model_paths
                                                                    .push(s);
                                                                added += 1;
                                                            }
                                                        }
                                                        if added > 0 {
                                                            view.rescan_models_keep_hidden();
                                                            view.status_hint =
                                                                Some(SharedString::from(format!(
                                                                    "自动发现新增 {added} 个本地 GGUF 模型"
                                                                )));
                                                            view.commit_auto_save(None, cx);
                                                        } else {
                                                            view.status_hint = Some(
                                                                "常见模型目录未发现新 GGUF 模型"
                                                                    .into(),
                                                            );
                                                            cx.notify();
                                                        }
                                                    });
                                                })
                                                .detach();
                                            }),
                                        ))
                                    })
                                    .when(hidden_count > 0, |row| {
                                        row.child(toolbar_outline_btn(
                                            "eng-restore-hidden",
                                            format!("恢复隐藏({hidden_count})"),
                                            cx.listener(move |this, _, window, cx| {
                                                if is_vision {
                                                    this.draft.hidden_vision_models.clear();
                                                } else {
                                                    this.draft.hidden_text_models.clear();
                                                }
                                                this.rescan_models_keep_hidden();
                                                this.commit_auto_save(Some(window), cx);
                                            }),
                                        ))
                                    })
                                    .child(toolbar_outline_btn(
                                        "eng-open-dir",
                                        i18n::t("Str_BtnOpenModelDir"),
                                        cx.listener(move |this, _, _, _| {
                                            let sub = if is_vision {
                                                "vision-models"
                                            } else {
                                                "text-models"
                                            };
                                            open_dir_in_explorer(&this.rt.base_dir.join(sub));
                                        }),
                                    ))
                                    .child(toolbar_outline_btn(
                                        "eng-refresh-models",
                                        "刷新扫描",
                                        cx.listener(|this, _, _, cx| {
                                            this.refresh_models(cx);
                                        }),
                                    ))
                                    .child(toolbar_primary_btn(
                                        "eng-open-dl",
                                        "下载更多模型",
                                        cx.listener(|this, _, _, _| {
                                            let tab = if this.draft.is_vision_work_mode() {
                                                ComponentTab::VisionModel
                                            } else {
                                                ComponentTab::TextModel
                                            };
                                            let _ = this.rt.native_tx.try_send(
                                                NativeEvent::OpenComponents(Some(tab)),
                                            );
                                        }),
                                    )),
                            ),
                    )
                    .child(render_model_list_frame(
                        "engine-models-scroll",
                        210.0,
                        &self.model_list_scroll,
                        cx.entity_id(),
                        "当前目录下暂无可用模型，可点击「下载更多模型」获取。",
                        model_items,
                        pal,
                    ))
                    .into_any_element(),
            ))
            .into_any_element()
    }
}
