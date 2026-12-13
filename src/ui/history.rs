use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::history::{self, HistoryItem, OcrHistoryItem};
use crate::core::i18n;
use crate::platform::clipboard;
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::AppStyleState;
use crate::ui::motion;
use crate::win_bridge;

/// 正式版翻译历史与 OCR 复制历史记录窗（带过滤缓存、高刷平滑滚动与切 Tab 过渡动画）
pub struct HistoryWindow {
    rt: Arc<AppRuntime>,
    tab_ocr: bool,
    trans_items: Vec<HistoryItem>,
    ocr_items: Vec<OcrHistoryItem>,
    search_input: Entity<InputState>,
    scroll_handle: motion::SmoothScroll,
    cached_filter_key: (bool, String, u64),
    cached_indices: Vec<usize>,
    tab_anim_gen: u64,
    confirm_anim_gen: u64,
    notice: Option<SharedString>,
    confirm_clear: bool,
    last_revision: u64,
    _subs: Vec<Subscription>,
}

impl HistoryWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        let trans_items = history::load_from(&rt.history_path);
        let ocr_items = history::load_ocr_from(&rt.ocr_history_path);
        let last_revision = history::revision();

        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("Str_HistorySearchPlaceholder"))
        });

        // P1-22: 订阅搜索框变更，输入即实时过滤
        let search_sub = cx.subscribe(&search_input, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });

        // P1-22: 监听历史修订号，新翻译/OCR 写入时自动刷新（零空闲磁盘轮询）
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let rev = history::revision();
                let res = this.update(cx, |view, cx| {
                    if rev != view.last_revision {
                        view.last_revision = rev;
                        view.reload(cx);
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            let dark = cx.global::<AppStyleState>().dark;
            win_bridge::register_aux_hwnd(hwnd);
            win_bridge::apply_window_icons(hwnd);
            win_bridge::apply_win11_dwm(hwnd, dark);
        }

        Self {
            rt,
            tab_ocr: false,
            trans_items,
            ocr_items,
            search_input,
            scroll_handle: motion::SmoothScroll::new(),
            cached_filter_key: (true, String::new(), u64::MAX),
            cached_indices: Vec::new(),
            tab_anim_gen: 0,
            confirm_anim_gen: 0,
            notice: None,
            confirm_clear: false,
            last_revision,
            _subs: vec![search_sub],
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.trans_items = history::load_from(&self.rt.history_path);
        self.ocr_items = history::load_ocr_from(&self.rt.ocr_history_path);
        self.last_revision = history::revision();
        self.cached_filter_key.2 = u64::MAX;
        cx.notify();
    }

    fn ensure_filtered_cache(&mut self, query: &str) {
        if self.cached_filter_key.0 == self.tab_ocr
            && self.cached_filter_key.1 == query
            && self.cached_filter_key.2 == self.last_revision
        {
            return;
        }
        self.cached_indices.clear();
        if !self.tab_ocr {
            for (i, item) in self.trans_items.iter().enumerate() {
                if query.is_empty()
                    || item.source.to_ascii_lowercase().contains(query)
                    || item.result.to_ascii_lowercase().contains(query)
                {
                    self.cached_indices.push(i);
                }
            }
        } else {
            for (i, item) in self.ocr_items.iter().enumerate() {
                if query.is_empty() || item.text.to_ascii_lowercase().contains(query) {
                    self.cached_indices.push(i);
                }
            }
        }
        self.cached_filter_key = (self.tab_ocr, query.to_string(), self.last_revision);
    }
}

impl Render for HistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scroll_handle.advance(cx.entity_id(), window);
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        let query = self
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        self.ensure_filtered_cache(&query);
        let tab_gen = self.tab_anim_gen;
        let confirm_gen = self.confirm_anim_gen;
        let hover_bg = pal.accent_soft;
        let hover_fg = pal.accent;

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.window_bg)
            .text_color(pal.text_primary)
            .font_family(pal.font_family)
            // 顶部栏
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p_4()
                    .bg(pal.sidebar_bg)
                    .border_b_1()
                    .border_color(pal.divider)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("hist-tab-trans")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(pal.pill_radius)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .bg(if !self.tab_ocr {
                                        pal.accent
                                    } else {
                                        pal.pill_bg
                                    })
                                    .text_color(if !self.tab_ocr {
                                        pal.accent_fg
                                    } else {
                                        pal.text_secondary
                                    })
                                    .when(self.tab_ocr, move |el| {
                                        el.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    })
                                    .child(format!(
                                        "{} ({})",
                                        i18n::t("Str_HistoryTabTranslate"),
                                        self.trans_items.len()
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.tab_ocr {
                                            this.tab_ocr = false;
                                            this.tab_anim_gen = this.tab_anim_gen.wrapping_add(1);
                                            this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .id("hist-tab-ocr")
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .rounded(pal.pill_radius)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .bg(if self.tab_ocr {
                                        pal.accent
                                    } else {
                                        pal.pill_bg
                                    })
                                    .text_color(if self.tab_ocr {
                                        pal.accent_fg
                                    } else {
                                        pal.text_secondary
                                    })
                                    .when(!self.tab_ocr, move |el| {
                                        el.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    })
                                    .child(format!(
                                        "{} ({})",
                                        i18n::t("Str_HistoryTabOcr"),
                                        self.ocr_items.len()
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.tab_ocr {
                                            this.tab_ocr = true;
                                            this.tab_anim_gen = this.tab_anim_gen.wrapping_add(1);
                                            this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("hist-refresh")
                                    .small()
                                    .outline()
                                    .label("刷新")
                                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            )
                            .child(
                                Button::new("hist-clear")
                                    .small()
                                    .danger()
                                    .label(i18n::t("Str_HistoryClearAll"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_clear = true;
                                        this.confirm_anim_gen = this.confirm_anim_gen.wrapping_add(1);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // 清空前二次确认条（P1-22）
            .when(self.confirm_clear, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_4()
                        .py_2p5()
                        .bg(pal.accent_soft)
                        .border_b_1()
                        .border_color(pal.accent)
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(i18n::t("Str_HistoryClearConfirm")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    Button::new("hist-clear-cancel")
                                        .xsmall()
                                        .outline()
                                        .label(i18n::t("Str_Cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_clear = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("hist-clear-confirm")
                                        .xsmall()
                                        .danger()
                                        .label(i18n::t("Str_Confirm"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_clear = false;
                                            if this.tab_ocr {
                                                history::clear_ocr_at(&this.rt.ocr_history_path);
                                            } else {
                                                history::clear_at(&this.rt.history_path);
                                            }
                                            this.notice = Some(SharedString::from(i18n::t("Str_HistoryEmpty")));
                                            this.reload(cx);
                                        })),
                                ),
                        )
                        .with_animation(
                            ("hist-confirm-anim", confirm_gen),
                            motion::panel_reveal_animation(),
                            |el, delta| motion::apply_fade_slide(el, delta, -6.0),
                        ),
                )
            })
            // 搜索栏
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .py_2p5()
                    .child(Input::new(&self.search_input).cleanable(true)),
            )
            // 列表滚区（缓存过滤索引 + Chromium 曲线平滑滚动 + 切 Tab 过渡）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .vertical_scrollbar(self.scroll_handle.handle())
                    .child(
                        div()
                            .id("hist-list-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(self.scroll_handle.handle())
                            .child(
                                div()
                                    .w_full()
                                    .min_h_full()
                                    .min_w_0()
                                    .px_4()
                                    .pb_4()
                                    .flex()
                                    .flex_col()
                                    .gap(pal.row_gap)
                                    .on_scroll(self.scroll_handle.wheel_listener(cx.entity_id()))
                                    .child(if !self.tab_ocr {
                                        if self.cached_indices.is_empty() {
                                            div()
                                                .p_6()
                                                .text_sm()
                                                .text_color(pal.text_muted)
                                                .child(if query.is_empty() {
                                                    i18n::t("Str_HistoryEmpty")
                                                } else {
                                                    i18n::t("Str_HistoryNoMatch")
                                                })
                                                .into_any_element()
                                        } else {
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_2p5()
                                                .children(self.cached_indices.iter().enumerate().map(
                                                    |(idx, &item_idx)| {
                                                        let item = &self.trans_items[item_idx];
                                                        let id_del = item.id.clone();
                                                        let src_copy = item.source.clone();
                                                        let res_copy = item.result.clone();
                                                        let meta_line = format!(
                                                            "{} · {} · {}",
                                                            item.time.chars().take(19).collect::<String>().replace('T', " "),
                                                            item.target,
                                                            item.engine
                                                        );
                                                        let src_display = item.source.clone();
                                                        let res_display = item.result.clone();
                                                        div()
                                                            .id(("h-trans-card", idx))
                                                            .flex_shrink_0()
                                                            .w_full()
                                                            .min_w_0()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_1p5()
                                                            .p(pal.card_pad)
                                                            .bg(pal.card_bg)
                                                            .border_1()
                                                            .border_color(pal.border)
                                                            .rounded(pal.card_radius)
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(pal.text_muted)
                                                                            .child(meta_line),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex()
                                                                            .gap_1()
                                                                            .child(
                                                                                Button::new(("h-copy-src", idx))
                                                                                    .xsmall()
                                                                                    .outline()
                                                                                    .label(i18n::t("Str_HistoryCopySrc"))
                                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                                        clipboard::suppress_for(900);
                                                                                        clipboard::try_set_clipboard_text(&src_copy);
                                                                                        this.notice = Some(SharedString::from(i18n::t("Str_HistoryCopiedSrc")));
                                                                                        cx.notify();
                                                                                    })),
                                                                            )
                                                                            .child(
                                                                                Button::new(("h-copy", idx))
                                                                                    .xsmall()
                                                                                    .outline()
                                                                                    .label(i18n::t("Str_HistoryCopyRes"))
                                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                                        clipboard::suppress_for(900);
                                                                                        clipboard::try_set_clipboard_text(&res_copy);
                                                                                        this.notice = Some(SharedString::from(i18n::t("Str_HistoryCopiedRes")));
                                                                                        cx.notify();
                                                                                    })),
                                                                            )
                                                                            .child(
                                                                                Button::new(("h-del", idx))
                                                                                    .xsmall()
                                                                                    .ghost()
                                                                                    .label(i18n::t("Str_Delete"))
                                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                                        history::delete_from(&this.rt.history_path, &id_del);
                                                                                        this.reload(cx);
                                                                                    })),
                                                                            ),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(pal.text_secondary)
                                                                    .whitespace_normal()
                                                                    .child(src_display),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .text_color(pal.text_primary)
                                                                    .whitespace_normal()
                                                                    .child(res_display),
                                                            )
                                                    },
                                                ))
                                                .with_animation(
                                                    ("hist-trans-anim", tab_gen),
                                                    motion::tab_enter_animation(),
                                                    |el, delta| motion::apply_fade_slide(el, delta, 6.0),
                                                )
                                                .into_any_element()
                                        }
                                    } else if self.cached_indices.is_empty() {
                                        div()
                                            .p_6()
                                            .text_sm()
                                            .text_color(pal.text_muted)
                                            .child(if query.is_empty() {
                                                i18n::t("Str_HistoryEmpty")
                                            } else {
                                                i18n::t("Str_HistoryNoMatch")
                                            })
                                            .into_any_element()
                                    } else {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_2p5()
                                            .children(self.cached_indices.iter().enumerate().map(
                                                |(idx, &item_idx)| {
                                                    let item = &self.ocr_items[item_idx];
                                                    let id_del = item.id.clone();
                                                    let txt_copy = item.text.clone();
                                                    let txt_display = item.text.clone();
                                                    let meta_line = format!(
                                                        "{} · {}",
                                                        item.time.chars().take(19).collect::<String>().replace('T', " "),
                                                        item.engine
                                                    );
                                                    div()
                                                        .id(("h-ocr-card", idx))
                                                        .flex_shrink_0()
                                                        .w_full()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1p5()
                                                        .p(pal.card_pad)
                                                        .bg(pal.card_bg)
                                                        .border_1()
                                                        .border_color(pal.border)
                                                        .rounded(pal.card_radius)
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(pal.text_muted)
                                                                        .child(meta_line),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .gap_1()
                                                                        .child(
                                                                            Button::new(("ho-copy", idx))
                                                                                .xsmall()
                                                                                .outline()
                                                                                .label(i18n::t("Str_PopupCopy"))
                                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                                    clipboard::suppress_for(900);
                                                                                    clipboard::try_set_clipboard_text(&txt_copy);
                                                                                    this.notice = Some(SharedString::from(i18n::t("Str_PopupCopied")));
                                                                                    cx.notify();
                                                                                })),
                                                                        )
                                                                        .child(
                                                                            Button::new(("ho-del", idx))
                                                                                .xsmall()
                                                                                .ghost()
                                                                                .label(i18n::t("Str_Delete"))
                                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                                    history::delete_ocr_from(&this.rt.ocr_history_path, &id_del);
                                                                                    this.reload(cx);
                                                                                })),
                                                                        ),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(pal.text_primary)
                                                                .whitespace_normal()
                                                                .child(txt_display),
                                                        )
                                                },
                                            ))
                                            .with_animation(
                                                ("hist-ocr-anim", tab_gen),
                                                motion::tab_enter_animation(),
                                                |el, delta| motion::apply_fade_slide(el, delta, 6.0),
                                            )
                                            .into_any_element()
                                    }),
                            ),
                    ),
            )
            // 底部提示条
            .when_some(self.notice.clone(), |el, msg| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .px_4()
                        .py_1p5()
                        .bg(pal.sidebar_bg)
                        .border_t_1()
                        .border_color(pal.divider)
                        .text_xs()
                        .text_color(pal.accent)
                        .child(msg),
                )
            })
    }
}
