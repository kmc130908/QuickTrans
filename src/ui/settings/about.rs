use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::{i18n, updater};
use crate::win_bridge::NativeEvent;

use super::widgets::{
    compact_outline_btn, open_external_url, toolbar_outline_btn, toolbar_primary_btn,
};

const REPO_URL: &str = "https://github.com/kmc130908/QuickTrans";
use super::SettingsWindow;

impl SettingsWindow {
    pub(super) fn render_page_about(
        &self,
        pal: &crate::styles::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(pal.row_gap)
            .child(self.render_card(
                &i18n::t("Str_P5SecAbout"),
                pal,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child({
                        let ver_text = format!("v{}", updater::CURRENT_VERSION);
                        let ver_copy = ver_text.clone();
                        let hover_bg = pal.accent_soft;
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .child(format!("{}：", i18n::t("Str_P5LblVersion"))),
                            )
                            .child(
                                div()
                                    .id("about-copy-version")
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(5.0))
                                    .bg(pal.pill_bg)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_primary)
                                    .hover(move |s| s.bg(hover_bg).text_color(pal.accent))
                                    .child(ver_text)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            ver_copy.clone(),
                                        ));
                                        this.show_capsule_toast(
                                            i18n::format("Str_MsgCopiedTextFmt", &[&ver_copy]),
                                            false,
                                            2200,
                                            cx,
                                        );
                                    })),
                            )
                    })
                    .child({
                        let dir_str = self.rt.base_dir.display().to_string();
                        let dir_copy_click = dir_str.clone();
                        let dir_copy_btn = dir_str.clone();
                        let hover_bg = pal.accent_soft;
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(format!("{}：", i18n::t("Str_P5LblConfigDir"))),
                            )
                            .child(
                                div()
                                    .id("about-copy-dir-text")
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(5.0))
                                    .bg(pal.pill_bg)
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .hover(move |s| s.bg(hover_bg).text_color(pal.accent))
                                    .child(dir_str)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            dir_copy_click.clone(),
                                        ));
                                        this.show_capsule_toast(
                                            i18n::format(
                                                "Str_MsgCopiedTextFmt",
                                                &[&dir_copy_click],
                                            ),
                                            false,
                                            2200,
                                            cx,
                                        );
                                    })),
                            )
                            .child(compact_outline_btn(
                                "about-copy-dir-btn",
                                i18n::t("Str_PopupCopy"),
                                cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        dir_copy_btn.clone(),
                                    ));
                                    this.show_capsule_toast(
                                        i18n::format("Str_MsgCopiedTextFmt", &[&dir_copy_btn]),
                                        false,
                                        2200,
                                        cx,
                                    );
                                }),
                            ))
                    })
                    .child({
                        let hover_bg = pal.accent_soft;
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(format!("{}：", i18n::t("Str_P5LblRepo"))),
                            )
                            .child(
                                div()
                                    .id("about-open-repo-link")
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(5.0))
                                    .bg(pal.pill_bg)
                                    .text_xs()
                                    .text_color(pal.accent)
                                    .hover(move |s| s.bg(hover_bg))
                                    .child(REPO_URL)
                                    .on_click(|_, _, _| {
                                        open_external_url(REPO_URL);
                                    }),
                            )
                            .child(compact_outline_btn(
                                "about-open-repo-btn",
                                i18n::t("Str_BtnOpen"),
                                |_, _, _| {
                                    open_external_url(REPO_URL);
                                },
                            ))
                            .child(compact_outline_btn(
                                "about-copy-repo-btn",
                                i18n::t("Str_PopupCopy"),
                                cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        REPO_URL.to_string(),
                                    ));
                                    this.show_capsule_toast(
                                        i18n::format("Str_MsgCopiedTextFmt", &[REPO_URL]),
                                        false,
                                        2200,
                                        cx,
                                    );
                                }),
                            ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .pt_1()
                            .child(toolbar_primary_btn(
                                "about-check-upd",
                                i18n::t("Str_TrayCheckUpdate"),
                                cx.listener(|this, _, _, cx| {
                                    this.update_status = Some("正在检查最新版本…".into());
                                    cx.notify();
                                    let rt = this.rt.clone();
                                    let (tx, rx) = async_channel::bounded(1);
                                    rt.tokio.spawn(async move {
                                        let res = updater::check_for_update().await;
                                        let _ = tx.send(res).await;
                                    });
                                    cx.spawn(async move |this, cx| {
                                        if let Ok(res) = rx.recv().await {
                                            let _ = this.update(cx, |view, cx| {
                                                match res {
                                                    Ok(Some(info)) => {
                                                        view.update_status =
                                                            Some(SharedString::from(format!(
                                                                "发现新版本 v{}：{}",
                                                                info.version, info.notes
                                                            )));
                                                        view.available_update = Some(info);
                                                    }
                                                    Ok(None) => {
                                                        view.update_status =
                                                            Some("当前已是最新版本".into());
                                                        view.available_update = None;
                                                    }
                                                    Err(e) => {
                                                        view.update_status =
                                                            Some(SharedString::from(e));
                                                    }
                                                }
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                }),
                            ))
                            .when_some(self.available_update.clone(), |el, info| {
                                el.child(
                                    toolbar_primary_btn(
                                        "about-download-upd",
                                        if self.update_downloading {
                                            i18n::t("Str_BtnDownloading")
                                        } else {
                                            i18n::t("Str_BtnDownloadUpdate")
                                        },
                                        cx.listener(move |this, _, _, cx| {
                                            this.update_downloading = true;
                                            this.update_status = Some("正在下载更新包…".into());
                                            cx.notify();
                                            let rt = this.rt.clone();
                                            let base_dir = rt.base_dir.clone();
                                            let info_bg = info.clone();
                                            let (tx, rx) = async_channel::unbounded::<
                                                Result<(u64, u64), Result<(), String>>,
                                            >();
                                            rt.tokio.spawn(async move {
                                                let tx_prog = tx.clone();
                                                let res = updater::download_update(
                                                    &info_bg,
                                                    &base_dir,
                                                    move |got, tot| {
                                                        let _ = tx_prog.try_send(Ok((got, tot)));
                                                    },
                                                )
                                                .await
                                                .map(|_| ());
                                                let _ = tx.send(Err(res)).await;
                                            });
                                            cx.spawn(async move |this, cx| {
                                                while let Ok(msg) = rx.recv().await {
                                                    match msg {
                                                        Ok((got, tot)) => {
                                                            let text = if tot > 0 {
                                                                format!(
                                                                    "正在下载更新：{:.1} / {:.1} MB",
                                                                    got as f64 / (1024.0 * 1024.0),
                                                                    tot as f64 / (1024.0 * 1024.0)
                                                                )
                                                            } else {
                                                                format!(
                                                                    "正在下载更新：{:.1} MB",
                                                                    got as f64 / (1024.0 * 1024.0)
                                                                )
                                                            };
                                                            let _ = this.update(cx, |view, cx| {
                                                                view.update_status =
                                                                    Some(SharedString::from(text));
                                                                cx.notify();
                                                            });
                                                        }
                                                        Err(done) => {
                                                            let _ = this.update(cx, |view, cx| {
                                                                view.update_downloading = false;
                                                                match done {
                                                                    Ok(()) => {
                                                                        view.update_ready_restart =
                                                                            true;
                                                                        view.update_status = Some(
                                                                            "更新包已就绪，点击「重启并应用更新」完成替换"
                                                                                .into(),
                                                                        );
                                                                    }
                                                                    Err(e) => {
                                                                        view.update_status = Some(
                                                                            SharedString::from(e),
                                                                        );
                                                                    }
                                                                }
                                                                cx.notify();
                                                            });
                                                            break;
                                                        }
                                                    }
                                                }
                                            })
                                            .detach();
                                        }),
                                    )
                                    .disabled(self.update_downloading),
                                )
                            })
                            .when(self.update_ready_restart, |el| {
                                el.child(toolbar_primary_btn(
                                    "about-apply-upd",
                                    i18n::t("Str_BtnRestartUpdate"),
                                    cx.listener(|this, _, _, cx| {
                                        if updater::apply_and_restart(&this.rt.base_dir) {
                                            let _ = this
                                                .rt
                                                .native_tx
                                                .try_send(NativeEvent::QuitApp);
                                        } else {
                                            this.update_status =
                                                Some("启动更新脚本失败，请重试".into());
                                            cx.notify();
                                        }
                                    }),
                                ))
                            })
                            .child(toolbar_outline_btn(
                                "about-open-welcome",
                                i18n::t("Str_P5OpenWelcome"),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.rt.native_tx.try_send(NativeEvent::OpenWelcome);
                                }),
                            ))
                            .child(toolbar_outline_btn(
                                "about-open-hist",
                                i18n::t("Str_P5OpenHistory"),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.rt.native_tx.try_send(NativeEvent::OpenHistory);
                                }),
                            )),
                    )
                    .when_some(self.update_status.clone(), |el, msg| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(pal.accent)
                                .whitespace_normal()
                                .child(msg),
                        )
                    })
                    .into_any_element(),
            ))
            .into_any_element()
    }
}
