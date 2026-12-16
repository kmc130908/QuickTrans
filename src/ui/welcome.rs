use std::sync::Arc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::engine::llama::GpuProbeResult;
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::AppStyleState;
use crate::ui::motion;
use crate::win_bridge::{self, NativeEvent};

type WelcomePageDef = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

const PAGE_KEYS: [WelcomePageDef; 4] = [
    (
        "Str_WelP1Header",
        "Str_WelP1Sub",
        &[
            ("Str_WelP1C1Title", "Str_WelP1C1Desc"),
            ("Str_WelP1C2Title", "Str_WelP1C2Desc"),
            ("Str_WelP1C4Title", "Str_WelP1C4Desc"),
            ("Str_WelP1C3Title", "Str_WelP1C3Desc"),
        ],
    ),
    (
        "Str_WelP2Header",
        "Str_WelP2Sub",
        &[
            ("Str_WelP2C1Title", "Str_WelP2C1Desc"),
            ("Str_WelP2C2Title", "Str_WelP2C2Desc"),
            ("Str_WelP2C3Title", "Str_WelP2C3Desc"),
        ],
    ),
    (
        "Str_WelP3Header",
        "Str_WelP3Sub",
        &[
            ("Str_WelP3C1Title", "Str_WelP3C1Desc"),
            ("Str_WelP3C2Title", "Str_WelP3C2Desc"),
            ("Str_WelP3C3Title", "Str_WelP3C3Desc"),
        ],
    ),
    (
        "Str_WelP4Header",
        "Str_WelP4Sub",
        &[
            ("Str_WelP4C1Title", "Str_WelP4C1Desc"),
            ("Str_WelP4C3Title", "Str_WelP4C3Desc"),
        ],
    ),
];

/// 4 页首次使用引导窗（第 4 页异步探测本机 GPU/Vulkan 并展示硬件推荐卡片，P2-10）
pub struct WelcomeWindow {
    rt: Arc<AppRuntime>,
    page: usize,
    gpu_probe: Option<GpuProbeResult>,
}

impl WelcomeWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            let dark = cx.global::<AppStyleState>().dark;
            win_bridge::register_aux_hwnd(hwnd);
            win_bridge::apply_window_icons(hwnd);
            win_bridge::apply_win11_dwm(hwnd, dark);
        }
        let engine = rt.engine.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { engine.probe_gpu() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.gpu_probe = Some(res);
                cx.notify();
            });
        })
        .detach();
        Self {
            rt,
            page: 0,
            gpu_probe: None,
        }
    }

    fn finish(&self, window: &mut Window, open_components: bool) {
        if let Err(e) = self.rt.update_config(|c| {
            c.welcome_shown = true;
        }) {
            crate::core::logger::log(format!("save welcome_shown failed: {e}"));
        }
        if open_components {
            let _ = self.rt.native_tx.try_send(NativeEvent::OpenComponents(None));
        }
        window.remove_window();
    }
}

impl Render for WelcomeWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        let (title_k, sub_k, cards) = PAGE_KEYS[self.page];
        let title = i18n::t(title_k);
        let subtitle = i18n::t(sub_k);
        let body = cards
            .iter()
            .map(|(tk, dk)| format!("• {}：{}\n", i18n::t(tk), i18n::t(dk)))
            .collect::<String>()
            .trim_end()
            .to_string();

        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .gap_4()
            .p_6()
            .bg(pal.window_bg)
            .text_color(pal.text_primary)
            .font_family(pal.font_family)
            // 顶部进度指示器（始终固定）
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.accent)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} / {}", self.page + 1, PAGE_KEYS.len())),
                    )
                    .child(
                        div().flex().gap_1p5().children((0..PAGE_KEYS.len()).map(|i| {
                            div()
                                .w(if i == self.page { px(24.0) } else { px(8.0) })
                                .h(px(6.0))
                                .rounded_full()
                                .bg(if i == self.page {
                                    pal.accent
                                } else {
                                    pal.pill_bg
                                })
                        })),
                    ),
            )
            // 中间主内容区：flex_1 + min_h_0 自适应防溢出，超长时可独立滚动，绝不挤掉底部按钮栏
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .bg(pal.card_bg)
                    .border_1()
                    .border_color(pal.border)
                    .rounded(pal.card_radius)
                    .child(
                        div()
                            .id("welcome-content-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .p_5()
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_xl()
                                            .font_weight(FontWeight::BOLD)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(pal.accent)
                                            .whitespace_normal()
                                            .child(subtitle),
                                    )
                                    .child(
                                        div()
                                            .pt_1()
                                            .text_sm()
                                            .text_color(pal.text_secondary)
                                            .whitespace_normal()
                                            .line_height(relative(1.7))
                                            .child(body),
                                    )
                                    // P2-10: 第 4 页动态 GPU/Vulkan 硬件探测推荐卡片
                                    .when(self.page == 3, |el| {
                                        let (hw_title, hw_desc) = match &self.gpu_probe {
                                            Some(p)
                                                if p.ok && p.backend.eq_ignore_ascii_case("cuda") =>
                                            {
                                                (
                                                    format!(
                                                        "{} ({})",
                                                        i18n::t("Str_WelP4AccelCudaTitle"),
                                                        p.device_name
                                                    ),
                                                    i18n::t("Str_WelP4AccelCudaDesc"),
                                                )
                                            }
                                            Some(p) if p.ok => (
                                                format!(
                                                    "{} ({})",
                                                    i18n::t("Str_WelP4AccelVulkanTitle"),
                                                    p.device_name
                                                ),
                                                i18n::t("Str_WelP4AccelVulkanDesc"),
                                            ),
                                            Some(_) => (
                                                i18n::t("Str_WelP4AccelCpuTitle"),
                                                i18n::t("Str_WelP4AccelCpuDesc"),
                                            ),
                                            None => (
                                                i18n::t("Str_WelP4AccelVulkanTitle"),
                                                i18n::t("Str_WelP4C2DescFallback"),
                                            ),
                                        };
                                        el.child(
                                            div()
                                                .mt_1()
                                                .p_3()
                                                .rounded(pal.card_radius)
                                                .bg(pal.accent_soft)
                                                .border_1()
                                                .border_color(pal.accent)
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.accent)
                                                        .whitespace_normal()
                                                        .child(hw_title),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(pal.text_secondary)
                                                        .whitespace_normal()
                                                        .child(hw_desc),
                                                ),
                                        )
                                    })
                                    .with_animation(
                                        ("welcome-page-anim", self.page),
                                        motion::tab_enter_animation(),
                                        |el, delta| motion::apply_fade_slide(el, delta, 8.0),
                                    ),
                            ),
                    ),
            )
            // 底部按钮栏（始终固定可见）
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new("wel-skip")
                            .small()
                            .ghost()
                            .label(i18n::t("Str_WelSkip"))
                            .on_click(cx.listener(|this, _, window, _| {
                                this.finish(window, false);
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(self.page > 0, |el| {
                                el.child(
                                    Button::new("wel-prev")
                                        .small()
                                        .outline()
                                        .label(i18n::t("Str_WelPrev"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.page = this.page.saturating_sub(1);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(self.page + 1 < PAGE_KEYS.len(), |el| {
                                el.child(
                                    Button::new("wel-next")
                                        .small()
                                        .primary()
                                        .label(i18n::t("Str_WelNext"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.page += 1;
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(self.page + 1 == PAGE_KEYS.len(), |el| {
                                el.child(
                                    Button::new("wel-comp")
                                        .small()
                                        .outline()
                                        .label(i18n::t("Str_P1OpenCompManager"))
                                        .on_click(cx.listener(|this, _, window, _| {
                                            this.finish(window, true);
                                        })),
                                )
                                .child(
                                    Button::new("wel-done")
                                        .small()
                                        .primary()
                                        .label(i18n::t("Str_WelStart"))
                                        .on_click(cx.listener(|this, _, window, _| {
                                            this.finish(window, false);
                                        })),
                                )
                            }),
                    ),
            )
    }
}
