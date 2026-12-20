use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::mpsc;

use crate::core::{history, i18n};
use crate::engine::translator::{self, TranslateEvent};
use crate::engine::{ocr, ocr_worker};
use crate::platform::{clipboard, grabber, speech};
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::{AppStyleState, Palette};
use crate::ui::motion;
use crate::win_bridge::{self, NativeEvent};

/// 简洁图钉矢量图标（由 GPUI 按 text_color 着色）
const PIN_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></svg>"#;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PopupBtnVariant {
    Primary,
    Secondary,
    Close,
}

/// 浮窗统一按钮构建器：消除纯黑/浅灰/描边矩形/深浅胶囊混用，仅主操作与激活态用主题强调色
fn popup_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: PopupBtnVariant,
    pal: &Palette,
) -> Stateful<Div> {
    let radius = pal.pill_radius.min(px(8.0));
    let base = div()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .px_2p5()
        .py_1()
        .rounded(radius)
        .border_1()
        .text_xs()
        .line_height(relative(1.2))
        .whitespace_nowrap()
        .child(label.into());

    match variant {
        PopupBtnVariant::Primary => base
            .bg(pal.accent)
            .border_color(pal.accent)
            .text_color(pal.accent_fg)
            .font_weight(FontWeight::SEMIBOLD)
            .hover({
                let hover_bg = pal.accent.opacity(0.88);
                move |s| s.bg(hover_bg).border_color(hover_bg)
            })
            .active({
                let active_bg = pal.accent.opacity(0.76);
                move |s| s.bg(active_bg).border_color(active_bg)
            }),
        PopupBtnVariant::Secondary => {
            let bg = pal.pill_bg.opacity(0.85);
            let border = pal.border;
            let fg = pal.text_primary.opacity(0.88);
            let hover_bg = pal.accent_soft;
            let hover_border = pal.accent.opacity(0.48);
            let hover_fg = pal.accent;
            let active_bg = pal.accent.opacity(0.24);
            base.bg(bg)
                .border_color(border)
                .text_color(fg)
                .font_weight(FontWeight::MEDIUM)
                .hover(move |s| {
                    s.bg(hover_bg)
                        .border_color(hover_border)
                        .text_color(hover_fg)
                })
                .active(move |s| s.bg(active_bg).border_color(hover_border).text_color(hover_fg))
        }
        PopupBtnVariant::Close => {
            let bg = pal.pill_bg.opacity(0.85);
            let border = pal.border;
            let fg = pal.text_secondary;
            let hover_bg: Hsla = rgba(0xEF444424).into();
            let hover_border: Hsla = rgba(0xEF444466).into();
            let hover_fg: Hsla = rgb(0xDC2626).into();
            let active_bg: Hsla = rgba(0xEF444438).into();
            base.px_2()
                .bg(bg)
                .border_color(border)
                .text_color(fg)
                .font_weight(FontWeight::SEMIBOLD)
                .hover(move |s| {
                    s.bg(hover_bg)
                        .border_color(hover_border)
                        .text_color(hover_fg)
                })
                .active(move |s| s.bg(active_bg).border_color(hover_border).text_color(hover_fg))
        }
    }
}

struct PopupSurfaceColors {
    alpha: f32,
    root_bg: Hsla,
    bar_bg: Hsla,
    src_bg: Hsla,
    res_bg: Hsla,
}

/// §6.13: PopupOpacity 真透明分层联动（保证合成后视觉不透明度精准等于 alpha，桌面真实透出）
fn compute_popup_surfaces(opacity: f32, pal: &Palette) -> PopupSurfaceColors {
    let alpha = opacity.clamp(
        crate::core::config::POPUP_OPACITY_MIN as f32,
        crate::core::config::POPUP_OPACITY_MAX as f32,
    );
    let (outer_alpha, inner_alpha) = if alpha >= 0.995 {
        (1.0_f32, 1.0_f32)
    } else {
        let outer = (alpha * 0.78).clamp(0.35, 0.96);
        let inner = ((alpha - outer) / (1.0 - outer)).clamp(0.12, 0.95);
        (outer, inner)
    };
    let mut root_bg = pal.window_bg;
    root_bg.a = outer_alpha;
    let mut bar_bg = pal.sidebar_bg;
    bar_bg.a = inner_alpha;
    let mut src_bg = pal.card_elevated_bg;
    src_bg.a = inner_alpha;
    let mut res_bg = pal.card_bg;
    res_bg.a = inner_alpha;
    PopupSurfaceColors {
        alpha,
        root_bg,
        bar_bg,
        src_bg,
        res_bg,
    }
}

fn popup_close_btn(
    id: impl Into<ElementId>,
    pal: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    popup_btn(id, "×", PopupBtnVariant::Close, pal)
        .w(px(26.0))
        .h(px(26.0))
        .p_0()
        .on_click(on_click)
}

fn popup_drag_zone(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_w(px(8.0))
        .h(px(24.0))
        .window_control_area(WindowControlArea::Drag)
}

fn popup_root_shell(
    id: &'static str,
    surfaces: &PopupSurfaceColors,
    pal: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .bg(surfaces.root_bg)
        .text_color(pal.text_primary)
        .font_family(pal.font_family)
        .border_1()
        .border_color(pal.border)
        .rounded(pal.card_radius)
        .overflow_hidden()
}

/// 顶栏右上角模型来源胶囊（低饱和单行省略，绝不挤压左侧语种或右侧钉住/关闭按钮）
fn popup_model_badge(id: &'static str, label: SharedString, pal: &Palette) -> AnyElement {
    let tip_text = label.clone();
    div()
        .id(id)
        .min_w_0()
        .max_w(px(156.0))
        .px_2()
        .py_0p5()
        .rounded(pal.pill_radius.min(px(8.0)))
        .bg(pal.pill_bg.opacity(0.75))
        .border_1()
        .border_color(pal.divider)
        .text_xs()
        .text_color(pal.text_secondary)
        .truncate()
        .child(label)
        .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
        .into_any_element()
}

fn popup_header_bar(
    bar_bg: Hsla,
    pal: &Palette,
    left: AnyElement,
    left_drag_id: &'static str,
    center: Option<(AnyElement, &'static str)>,
    right: AnyElement,
) -> Div {
    div()
        .flex_shrink_0()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .px_3()
        .py_2()
        .bg(bar_bg)
        .border_b_1()
        .border_color(pal.divider)
        .child(left)
        .child(popup_drag_zone(left_drag_id))
        .when_some(center, |el, (center_el, right_drag_id)| {
            el.child(center_el).child(popup_drag_zone(right_drag_id))
        })
        .child(right)
}

fn popup_body_shell() -> Div {
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .p_3()
        .gap_2p5()
        .overflow_hidden()
}

fn popup_source_card(
    title: impl Into<SharedString>,
    actions: AnyElement,
    body: AnyElement,
    src_bg: Hsla,
    pal: &Palette,
) -> Div {
    div()
        .flex_shrink_0()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1p5()
        .p_2p5()
        .bg(src_bg)
        .border_1()
        .border_color(pal.divider)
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
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_muted)
                        .child(title.into()),
                )
                .child(actions),
        )
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn popup_result_card(
    title: impl Into<SharedString>,
    title_extra: Option<AnyElement>,
    actions: AnyElement,
    scroll_id: &'static str,
    max_h: Option<f32>,
    scroll: &motion::SmoothScroll,
    view_id: EntityId,
    text: impl Into<SharedString>,
    res_bg: Hsla,
    pal: &Palette,
) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .bg(res_bg)
        .border_1()
        .border_color(pal.border)
        .rounded(pal.card_radius)
        .overflow_hidden()
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .pt_2p5()
                .pb_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent)
                                .child(title.into()),
                        )
                        .when_some(title_extra, |el, extra| el.child(extra)),
                )
                .child(div().flex_shrink_0().child(actions)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .when_some(max_h, |el, h| el.max_h(px(h)))
                .overflow_hidden()
                .vertical_scrollbar(scroll.handle())
                .child(
                    div()
                        .id(scroll_id)
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(scroll.handle())
                        .child(
                            div()
                                .w_full()
                                .min_h_full()
                                .px_3()
                                .pb_3()
                                .pt_1()
                                .whitespace_normal()
                                .text_base()
                                .text_color(pal.text_primary)
                                .line_height(relative(1.6))
                                .on_scroll(scroll.wheel_listener(view_id))
                                .child(text.into()),
                        ),
                ),
        )
}

fn popup_footer_bar(bar_bg: Hsla, pal: &Palette, left: AnyElement, right: AnyElement) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .min_w_0()
        .px_3()
        .py_1p5()
        .bg(bar_bg)
        .border_t_1()
        .border_color(pal.divider)
        .text_xs()
        .text_color(pal.text_muted)
        .child(left)
        .child(right)
}

/// 归一化原文文本用于多浮窗同文判重：去除首尾空白并合并连续空白为单个空格
pub fn normalize_source_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Debug)]
pub enum PopupLaunch {
    TranslateText {
        source: String,
        source_hwnd: isize,
        auto_translate: bool,
        ocr_png: Option<Vec<u8>>,
    },
    ManualInput,
    VisionImage {
        png_bytes: Vec<u8>,
        source_hwnd: isize,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SpeakRole {
    Source,
    Result,
}

fn target_lang_to_tts_code(target_lang: &str) -> &'static str {
    match target_lang {
        "简体中文" | "繁体中文" | "繁體中文" => "zh",
        "英语" | "英文" => "en",
        "日语" | "日文" => "ja",
        "韩语" | "韩文" => "ko",
        "法语" => "fr",
        "德语" => "de",
        "西班牙语" => "es",
        "俄语" => "ru",
        "葡萄牙语" => "pt",
        "意大利语" => "it",
        "阿拉伯语" => "ar",
        "泰语" => "th",
        "越南语" => "vi",
        _ => "en",
    }
}

/// 正式版 QuickTrans 划词翻译 / 视觉直译 / 手动输入浮窗
pub struct TranslatePopup {
    rt: Arc<AppRuntime>,
    source_hwnd: isize,
    popup_hwnd: isize,
    mode: String, // translate / polish / explain
    target_lang: String,
    quick_langs: Vec<String>,
    editing_quick_langs: bool,
    quick_langs_draft: Vec<String>,
    supports_modes: bool,
    no_activate: bool,
    editing_source: bool,
    temp_show_source: bool,
    source_before_edit: String,
    last_ocr_png: Option<Vec<u8>>,
    re_ocr_running: bool,
    pinned: bool,
    topmost_yielded: bool,
    streaming: bool,
    speaking_role: Option<SpeakRole>,
    speak_job_gen: u64,
    hovered: bool,
    result_text: SharedString,
    status_text: SharedString,
    engine_label: SharedString,
    pending_source_sync: Option<String>,
    input_state: Entity<InputState>,
    source_scroll: motion::SmoothScroll,
    result_scroll: motion::SmoothScroll,
    drawer_anim_gen: u64,
    flash_highlight: bool,
    flash_gen: u64,
    job_gen: u64,
    opened_at: Instant,
    lost_focus_since: Option<Instant>,
    lost_focus_ticks: u8,
    _subs: Vec<Subscription>,
}

impl TranslatePopup {
    pub fn new(
        launch: PopupLaunch,
        placement: win_bridge::PopupPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        cx.global::<AppStyleState>().apply_window_font_scale(window);
        let cfg = rt.config_snapshot();
        let supports_modes = translator::supports_prompt_modes(&cfg);
        let quick_langs = cfg.quick_languages.clone();
        let engine_label = rt.engine_display_label(&cfg);

        let (initial_source, source_hwnd, is_manual, vision_png, last_ocr_png, should_run_text) =
            match launch {
                PopupLaunch::TranslateText {
                    source,
                    source_hwnd,
                    auto_translate,
                    ocr_png,
                } => (source, source_hwnd, false, None, ocr_png, auto_translate),
                PopupLaunch::ManualInput => (String::new(), 0, true, None, None, false),
                PopupLaunch::VisionImage {
                    png_bytes,
                    source_hwnd,
                } => (
                    "正在识别图片中的文字…".to_string(),
                    source_hwnd,
                    false,
                    Some(png_bytes.clone()),
                    Some(png_bytes),
                    false,
                ),
            };

        let target_lang = if initial_source.trim().is_empty() || vision_png.is_some() {
            cfg.target_language.clone()
        } else {
            translator::resolve_target(&initial_source, &cfg, None)
        };

        let input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入或粘贴要翻译的文字，按 Enter 提交…")
                .default_value(initial_source.clone())
        });

        // P1-23: 手动输入 / 编辑原文支持 Enter / Ctrl+Enter 提交并恢复 no_activate
        let enter_sub = cx.subscribe_in(&input_state, window, |this, _, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev
                && this.editing_source
            {
                this.submit_source_edit(window, cx);
            }
        });

        let mut this = Self {
            rt: rt.clone(),
            source_hwnd,
            popup_hwnd: 0,
            mode: "translate".into(),
            target_lang,
            quick_langs: quick_langs.clone(),
            editing_quick_langs: false,
            quick_langs_draft: quick_langs,
            supports_modes,
            no_activate: !is_manual,
            editing_source: is_manual,
            temp_show_source: is_manual,
            source_before_edit: initial_source.clone(),
            last_ocr_png,
            re_ocr_running: false,
            pinned: false,
            topmost_yielded: false,
            streaming: false,
            speaking_role: None,
            speak_job_gen: 0,
            hovered: false,
            result_text: SharedString::from(if is_manual {
                i18n::t("Str_PopupSubmitTip")
            } else {
                i18n::t("Str_PopupTranslating")
            }),
            status_text: SharedString::from(if is_manual {
                i18n::t("Str_TrayInput")
            } else {
                i18n::t("Str_PopupCloseTip")
            }),
            engine_label: SharedString::from(engine_label),
            pending_source_sync: None,
            input_state,
            source_scroll: motion::SmoothScroll::new(),
            result_scroll: motion::SmoothScroll::new(),
            drawer_anim_gen: 0,
            flash_highlight: false,
            flash_gen: 0,
            job_gen: 0,
            opened_at: Instant::now(),
            lost_focus_since: None,
            lost_focus_ticks: 0,
            _subs: vec![enter_sub],
        };

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            this.popup_hwnd = hwnd.0 as isize;
            let dark = cx.global::<AppStyleState>().dark;
            win_bridge::register_popup_hwnd(hwnd);
            win_bridge::install_no_activate_subclass(hwnd);
            win_bridge::apply_win11_dwm(hwnd, dark);
            win_bridge::set_window_no_activate(hwnd, !is_manual);

            // 将精确物理矩形同步、WM_SIZE 派发与 GPUI 视口同步延后到 Window::new 完成后执行，
            // 显式调用 window.bounds_changed(cx) 同步 viewport_size 与 scale_factor（window.defer 期间
            // SetWindowPos 触发的 on_resize 回调会因窗口借用重入被跳过），确保首帧即像素级完整显示。
            let weak = cx.entity().downgrade();
            let raw_hwnd = hwnd.0 as isize;
            let input_state_for_focus = this.input_state.clone();
            window.defer(cx, move |window, cx| {
                let h = windows::Win32::Foundation::HWND(raw_hwnd as *mut _);
                win_bridge::apply_popup_window_rect(h, placement, !is_manual);
                window.bounds_changed(cx);
                if is_manual {
                    if !win_bridge::bring_window_to_front(h) {
                        window.activate_window();
                    }
                    input_state_for_focus.update(cx, |s, cx| s.focus(window, cx));
                }
                window.refresh();
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }

        // 启动自动关闭与智能退让守卫（每 150ms 检查前台窗口几何覆盖 + 定时关闭，推理/朗读/悬停/辅助窗激活时自动暂停 §6.21）
        this.start_auto_close_guard(window, cx);

        if let Some(png) = vision_png {
            this.start_vision_job(png, cx);
        } else if should_run_text && !initial_source.trim().is_empty() {
            this.start_text_job(None, cx);
        }

        this
    }

    pub fn popup_hwnd(&self) -> isize {
        self.popup_hwnd
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking_role.is_some()
    }

    /// 其他浮窗开始朗读时，立即清理本浮窗的朗读按钮高亮与状态（不中断新朗读）
    pub fn stop_speaking_state(&mut self, cx: &mut Context<Self>) {
        if self.speaking_role.is_some() {
            self.speak_job_gen = self.speak_job_gen.wrapping_add(1);
            self.speaking_role = None;
            self.opened_at = Instant::now();
            self.lost_focus_since = None;
            self.lost_focus_ticks = 0;
            cx.notify();
        }
    }

    /// 同文判重命中时，触发约 500ms 边框高亮闪烁提示并重置计时
    pub fn trigger_highlight_flash(&mut self, cx: &mut Context<Self>) {
        self.flash_gen = self.flash_gen.wrapping_add(1);
        let my_gen = self.flash_gen;
        self.flash_highlight = true;
        self.opened_at = Instant::now();
        self.lost_focus_since = None;
        self.lost_focus_ticks = 0;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(520))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.flash_gen == my_gen {
                    view.flash_highlight = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 在「钉住后多开」模式下原地复用当前未钉住浮窗展示新内容，避免销毁重建闪烁
    pub fn reload_launch(
        &mut self,
        launch: PopupLaunch,
        placement: win_bridge::PopupPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_speaking() {
            self.speak_job_gen = self.speak_job_gen.wrapping_add(1);
            speech::stop();
            self.speaking_role = None;
        }

        let cfg = self.rt.config_snapshot();
        self.supports_modes = translator::supports_prompt_modes(&cfg);
        self.quick_langs = cfg.quick_languages.clone();
        self.quick_langs_draft = self.quick_langs.clone();
        self.editing_quick_langs = false;
        self.engine_label = SharedString::from(self.rt.engine_display_label(&cfg));
        self.mode = "translate".into();
        self.re_ocr_running = false;
        self.flash_highlight = false;
        self.pending_source_sync = None;
        self.opened_at = Instant::now();
        self.lost_focus_since = None;
        self.lost_focus_ticks = 0;
        self.source_scroll.set_offset(point(px(0.0), px(0.0)));
        self.result_scroll.set_offset(point(px(0.0), px(0.0)));

        let (initial_source, source_hwnd, is_manual, vision_png, last_ocr_png, should_run_text) =
            match launch {
                PopupLaunch::TranslateText {
                    source,
                    source_hwnd,
                    auto_translate,
                    ocr_png,
                } => (source, source_hwnd, false, None, ocr_png, auto_translate),
                PopupLaunch::ManualInput => (String::new(), 0, true, None, None, false),
                PopupLaunch::VisionImage {
                    png_bytes,
                    source_hwnd,
                } => (
                    "正在识别图片中的文字…".to_string(),
                    source_hwnd,
                    false,
                    Some(png_bytes.clone()),
                    Some(png_bytes),
                    false,
                ),
            };

        self.source_hwnd = source_hwnd;
        self.last_ocr_png = last_ocr_png;
        self.source_before_edit = initial_source.clone();
        self.editing_source = is_manual;
        self.temp_show_source = is_manual;
        self.no_activate = !is_manual;
        self.target_lang = if initial_source.trim().is_empty() || vision_png.is_some() {
            cfg.target_language.clone()
        } else {
            translator::resolve_target(&initial_source, &cfg, None)
        };
        self.input_state.update(cx, |s, cx| {
            s.set_value(initial_source.clone(), window, cx);
        });
        self.result_text = SharedString::from(if is_manual {
            i18n::t("Str_PopupSubmitTip")
        } else {
            i18n::t("Str_PopupTranslating")
        });
        self.status_text = SharedString::from(if is_manual {
            i18n::t("Str_TrayInput")
        } else {
            i18n::t("Str_PopupCloseTip")
        });

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::set_window_no_activate(hwnd, !is_manual);
            win_bridge::apply_popup_window_rect(hwnd, placement, !is_manual);
            window.bounds_changed(cx);
            if is_manual {
                if !win_bridge::bring_window_to_front(hwnd) {
                    window.activate_window();
                }
                self.input_state.update(cx, |s, cx| s.focus(window, cx));
            }
            window.refresh();
        }

        if let Some(png) = vision_png {
            self.start_vision_job(png, cx);
        } else if should_run_text && !initial_source.trim().is_empty() {
            self.start_text_job(None, cx);
        } else {
            // 切回手动输入时递增 job_gen 终止旧流式任务
            self.job_gen = self.job_gen.wrapping_add(1);
            self.streaming = false;
            cx.notify();
        }
    }

    fn begin_opening_aux_window(&mut self) {
        win_bridge::begin_opening_aux_window(3000);
        self.topmost_yielded = true;
        self.no_activate = false;
        self.lost_focus_since = None;
        self.lost_focus_ticks = 0;
    }

    fn start_auto_close_guard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let win_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;

                let should_close = this
                    .update(cx, |view, cx| {
                        let cfg = view.rt.config_snapshot();
                        let fg = win_bridge::get_foreground_hwnd();
                        let any_aux_open = win_bridge::has_any_aux_window_open();
                        let in_grace = win_bridge::in_aux_opening_grace();
                        let fg_is_aux = win_bridge::is_quicktrans_aux_foreground(fg);
                        let aux_active = fg_is_aux || in_grace;
                        let yielded_now = win_bridge::is_popup_topmost_yielded();
                        let keep_yielded_for_popup_focus =
                            yielded_now && any_aux_open && win_bridge::is_popup_window_hwnd(fg);

                        // 严格对齐老版 PopupWindow.CheckForeground 的「智能退让置顶」状态机：
                        // - 前台切换到本软件辅助窗或处于刚打开保护期：临时降级非置顶并放开 WS_EX_NOACTIVATE，暂停失焦自动关闭
                        // - 降级期间点击任意自家浮窗且辅助窗仍开启：保持普通可激活态置前显示并暂停失焦自动关闭
                        // - 切回外部软件或关掉所有自家辅助窗：自动恢复本浮窗置顶，非编辑态同步恢复 WS_EX_NOACTIVATE
                        if view.popup_hwnd != 0 {
                            if aux_active {
                                if fg_is_aux && in_grace {
                                    win_bridge::clear_aux_opening_grace();
                                }
                                if !yielded_now {
                                    let behind = fg_is_aux
                                        .then_some(windows::Win32::Foundation::HWND(fg as *mut _));
                                    win_bridge::yield_popup_topmost(behind);
                                }
                                view.topmost_yielded = true;
                                view.no_activate = false;
                                view.lost_focus_since = None;
                                view.lost_focus_ticks = 0;
                                return false;
                            } else if keep_yielded_for_popup_focus {
                                view.topmost_yielded = true;
                                view.no_activate = false;
                                view.lost_focus_since = None;
                                view.lost_focus_ticks = 0;
                                return false;
                            } else if yielded_now || view.topmost_yielded {
                                if !any_aux_open {
                                    win_bridge::clear_aux_opening_grace();
                                }
                                win_bridge::clear_popup_topmost_yielded();
                                let restore_no_act = !view.editing_source;
                                win_bridge::restore_popup_topmost_hwnd(
                                    windows::Win32::Foundation::HWND(view.popup_hwnd as *mut _),
                                    restore_no_act,
                                );
                                view.topmost_yielded = false;
                                view.no_activate = restore_no_act;
                            }
                        }

                        // 钉住 / 推理中 / 朗读中 / 编辑态：暂停自动关闭与定时关闭（§6.21）
                        if view.pinned
                            || view.streaming
                            || view.is_speaking()
                            || view.editing_source
                        {
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            return false;
                        }

                        // 1. 定时自动关闭（悬停暂停开启时亦暂停定时关闭）
                        if cfg.popup_timed_close_enabled
                            && cfg.popup_timed_close_seconds > 0
                            && !(view.hovered && cfg.popup_auto_close_pause_on_hover)
                            && view.opened_at.elapsed()
                                >= Duration::from_secs(cfg.popup_timed_close_seconds as u64)
                        {
                            return true;
                        }

                        // 2. 失焦几何完全覆盖（≥95%）才自动关闭（在原软件内操作或分屏/副屏/未完全遮挡时保持开启）
                        if !cfg.popup_auto_close {
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            return false;
                        }

                        let wait_secs = cfg.popup_auto_close_seconds.max(0) as u64;
                        // 0 秒立即关闭不因悬停暂停（与原版一致）
                        if wait_secs > 0 && view.hovered && cfg.popup_auto_close_pause_on_hover {
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            return false;
                        }

                        // 源窗口已关闭时直接允许关闭
                        if view.source_hwnd != 0 && !win_bridge::is_window_alive(view.source_hwnd) {
                            return true;
                        }

                        let is_own_or_source = fg == 0
                            || fg == view.popup_hwnd
                            || win_bridge::is_popup_window_hwnd(fg)
                            || aux_active
                            || win_bridge::is_same_window_family(fg, view.source_hwnd)
                            || win_bridge::is_same_window_family(fg, view.popup_hwnd);

                        if is_own_or_source {
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            return false;
                        }

                        // 仅当其他外部应用窗口完全覆盖浮窗（可见区域交集 ≥ 95%）时，才启动失焦防抖与倒计时
                        if !win_bridge::is_popup_covered_by_window(view.popup_hwnd, fg, 0.95) {
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            return false;
                        }

                        // 2-tick 失焦防抖，防止瞬时焦点切换抖动误关浮窗
                        view.lost_focus_ticks = view.lost_focus_ticks.saturating_add(1);
                        if view.lost_focus_ticks < 2 {
                            return false;
                        }

                        let since = *view.lost_focus_since.get_or_insert_with(Instant::now);
                        let elapsed = since.elapsed();
                        let _ = cx;
                        elapsed >= Duration::from_secs(wait_secs)
                    })
                    .unwrap_or(false);

                if should_close {
                    let _ = this.update(cx, |view, _| {
                        if view.is_speaking() {
                            speech::stop();
                            view.speaking_role = None;
                        }
                    });
                    let _ = cx.update_window(win_handle, |_, window, _| {
                        window.remove_window();
                    });
                    return;
                }
            }
        })
        .detach();
    }

    fn set_no_activate(&mut self, no_activate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !no_activate {
            self.no_activate = false;
            if let Some(hwnd) = win_bridge::extract_hwnd(window) {
                win_bridge::set_window_ex_no_activate(hwnd, false);
                win_bridge::set_window_ime_enabled(hwnd, true);
                if !win_bridge::bring_window_to_front(hwnd) {
                    window.activate_window();
                }
            } else {
                window.activate_window();
            }
            self.status_text = SharedString::from(i18n::t("Str_PopupEditTip"));
        } else {
            self.editing_source = false;
            let yielded = win_bridge::is_popup_topmost_yielded();
            if let Some(hwnd) = win_bridge::extract_hwnd(window) {
                win_bridge::set_window_ime_enabled(hwnd, false);
                if !yielded {
                    win_bridge::set_window_ex_no_activate(hwnd, true);
                }
            }
            self.no_activate = !yielded;
            self.status_text = SharedString::from(i18n::t("Str_PopupCloseTip"));
        }
        cx.notify();
    }

    fn begin_source_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_source {
            return;
        }
        self.source_before_edit = self.input_state.read(cx).value().to_string();
        self.editing_source = true;
        self.set_no_activate(false, window, cx);
        let input_state = self.input_state.clone();
        input_state.update(cx, |s, cx| s.focus(window, cx));
        window.defer(cx, move |window, cx| {
            input_state.update(cx, |s, cx| s.focus(window, cx));
        });
    }

    fn submit_source_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_source = false;
        self.set_no_activate(true, window, cx);
        let norm = normalize_source_text(self.input_state.read(cx).value().as_ref());
        if self.popup_hwnd != 0 {
            let _ = self
                .rt
                .native_tx
                .try_send(NativeEvent::PopupSourceChanged {
                    hwnd: self.popup_hwnd,
                    normalized_source: norm,
                });
        }
        self.start_text_job(None, cx);
    }

    fn cancel_source_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.source_before_edit.clone();
        self.input_state.update(cx, |s, cx| {
            s.set_value(prev, window, cx);
        });
        self.editing_source = false;
        self.set_no_activate(true, window, cx);
    }

    fn trigger_offline_re_ocr(&mut self, cx: &mut Context<Self>) {
        let Some(png) = self.last_ocr_png.clone() else {
            return;
        };
        if self.re_ocr_running {
            return;
        }
        self.re_ocr_running = true;
        self.status_text = SharedString::from(i18n::t("Str_PopupReOcr"));
        cx.notify();

        let rt = self.rt.clone();
        let base_dir = rt.base_dir.clone();
        let cfg = rt.config_snapshot();
        let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
        rt.tokio.spawn(async move {
            let res = ocr_worker::recognize_png_bytes(&png, &base_dir, &cfg).await;
            let _ = tx.send(res).await;
        });

        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    view.re_ocr_running = false;
                    match res {
                        Ok(txt) if !txt.trim().is_empty() => {
                            let norm = normalize_source_text(&txt);
                            view.pending_source_sync = Some(txt.clone());
                            view.source_before_edit = txt;
                            if view.popup_hwnd != 0 {
                                let _ = view
                                    .rt
                                    .native_tx
                                    .try_send(NativeEvent::PopupSourceChanged {
                                        hwnd: view.popup_hwnd,
                                        normalized_source: norm,
                                    });
                            }
                            view.start_text_job(None, cx);
                        }
                        Ok(_) => {
                            view.status_text = SharedString::from(i18n::t("Str_PopupEmptyResult"));
                            cx.notify();
                        }
                        Err(e) => {
                            view.status_text = SharedString::from(format!("{}: {e}", i18n::t("Str_PopupFailed")));
                            cx.notify();
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn start_text_job(&mut self, override_target: Option<String>, cx: &mut Context<Self>) {
        let raw_source = self.input_state.read(cx).value().to_string();
        let cfg = self.rt.config_snapshot();
        let text = if cfg.smart_join_lines {
            translator::smart_join_lines(&raw_source)
        } else {
            raw_source.clone()
        };
        if text.trim().is_empty() {
            self.status_text = "请先输入或选中要翻译的内容".into();
            cx.notify();
            return;
        }

        let target = translator::resolve_target(&text, &cfg, override_target.as_deref());
        self.target_lang = target.clone();
        self.job_gen = self.job_gen.wrapping_add(1);
        let my_gen = self.job_gen;
        self.streaming = true;
        self.result_text = SharedString::from("");
        self.status_text = SharedString::from("正在连接翻译引擎…");
        self.engine_label = SharedString::from(self.rt.engine_display_label(&cfg));
        self.opened_at = Instant::now();
        cx.notify();

        let rt = self.rt.clone();
        let rt_bg = rt.clone();
        let mode = self.mode.clone();
        let allow_word_dict = cfg.word_dict_enabled && self.supports_modes;
        let (tx, rx) = mpsc::unbounded_channel::<TranslateEvent>();

        rt.tokio.spawn(async move {
            let is_api = cfg.engine.eq_ignore_ascii_case("api");
            let _local_guard = if is_api {
                None
            } else {
                let guard = match rt_bg.local_infer_lock.try_lock() {
                    Ok(g) => g,
                    Err(_) => {
                        let _ = tx.send(TranslateEvent::Queued);
                        rt_bg.local_infer_lock.lock().await
                    }
                };
                if tx.is_closed() {
                    return;
                }
                let _ = tx.send(TranslateEvent::Started);
                Some(guard)
            };

            let _lease = rt_bg.engine.acquire_translate_lease(
                15 * 60,
                cfg.active_unload_policy(),
                cfg.prewarm_model,
            );
            let local_url = if is_api {
                String::new()
            } else {
                match rt_bg.ensure_local_engine().await {
                    Ok((url, _)) => url,
                    Err(err) => {
                        let _ = tx.send(TranslateEvent::Error(err));
                        return;
                    }
                }
            };
            if tx.is_closed() {
                return;
            }

            translator::run_translate(
                text,
                cfg,
                local_url,
                target,
                mode,
                allow_word_dict,
                tx,
            )
            .await;
        });

        self.consume_stream(my_gen, raw_source, rx, cx);
    }

    fn start_vision_job(&mut self, png_bytes: Vec<u8>, cx: &mut Context<Self>) {
        let cfg = self.rt.config_snapshot();
        self.job_gen = self.job_gen.wrapping_add(1);
        let my_gen = self.job_gen;
        self.streaming = true;
        self.result_text = SharedString::from("");
        self.status_text = SharedString::from("正在通过视觉模型识图直译…");
        self.engine_label = SharedString::from(self.rt.engine_display_label(&cfg));
        self.opened_at = Instant::now();
        cx.notify();

        let rt = self.rt.clone();
        let rt_bg = rt.clone();
        let (tx, rx) = mpsc::unbounded_channel::<TranslateEvent>();
        let data_url = ocr::png_bytes_to_data_url(&png_bytes);

        rt.tokio.spawn(async move {
            let _local_guard = match rt_bg.local_infer_lock.try_lock() {
                Ok(g) => g,
                Err(_) => {
                    let _ = tx.send(TranslateEvent::Queued);
                    rt_bg.local_infer_lock.lock().await
                }
            };
            if tx.is_closed() {
                return;
            }
            let _ = tx.send(TranslateEvent::Started);

            let _lease = rt_bg.engine.acquire_translate_lease(
                15 * 60,
                cfg.active_unload_policy(),
                cfg.prewarm_model,
            );
            match rt_bg.ensure_local_engine().await {
                Ok((url, _)) => {
                    if !tx.is_closed() {
                        translator::run_vision_translate(data_url, cfg, url, tx).await;
                    }
                }
                Err(err) => {
                    let _ = tx.send(TranslateEvent::Error(err));
                }
            }
        });

        self.consume_stream(my_gen, String::new(), rx, cx);
    }

    /// 100ms 批量刷新流式缓冲：避免每个 token 触发全窗重绘（低开销渲染原则）
    fn consume_stream(
        &self,
        my_gen: u64,
        fallback_source: String,
        mut rx: mpsc::UnboundedReceiver<TranslateEvent>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let mut acc = String::new();
            let mut last_flush = Instant::now();
            let mut dirty = false;
            let mut final_source = fallback_source;

            loop {
                let maybe_ev = rx.try_recv();
                match maybe_ev {
                    Ok(TranslateEvent::Queued) => {
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen == my_gen {
                                let msg = SharedString::from(i18n::t("Str_PopupQueued"));
                                view.status_text = msg.clone();
                                if view.result_text.is_empty() {
                                    view.result_text = msg;
                                }
                                cx.notify();
                            }
                        });
                    }
                    Ok(TranslateEvent::Started) => {
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen == my_gen {
                                view.status_text =
                                    SharedString::from(i18n::t("Str_PopupTranslating"));
                                view.result_text = SharedString::from("");
                                cx.notify();
                            }
                        });
                    }
                    Ok(TranslateEvent::SourceProgress(src)) => {
                        final_source = src.clone();
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen == my_gen {
                                view.pending_source_sync = Some(src.clone());
                                view.status_text = SharedString::from(format!("识图中：{} 字", src.chars().count()));
                                cx.notify();
                            }
                        });
                    }
                    Ok(TranslateEvent::SourceComplete(src)) => {
                        if !src.is_empty() {
                            final_source = src.clone();
                        }
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen == my_gen {
                                if !src.is_empty() {
                                    let norm = normalize_source_text(&src);
                                    view.pending_source_sync = Some(src);
                                    if view.popup_hwnd != 0 {
                                        let _ = view.rt.native_tx.try_send(
                                            NativeEvent::PopupSourceChanged {
                                                hwnd: view.popup_hwnd,
                                                normalized_source: norm,
                                            },
                                        );
                                    }
                                }
                                view.status_text = "正在生成译文…".into();
                                cx.notify();
                            }
                        });
                    }
                    Ok(TranslateEvent::Chunk(piece)) => {
                        acc.push_str(&piece);
                        dirty = true;
                    }
                    Ok(TranslateEvent::Done) => {
                        let cleaned_raw = translator::strip_preamble(&acc);
                        let src_for_hist = final_source.clone();
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen != my_gen {
                                return;
                            }
                            let cleaned = if view.mode == "polish" || view.mode == "explain" {
                                translator::strip_markdown_bold(&cleaned_raw)
                            } else {
                                cleaned_raw.clone()
                            };
                            view.streaming = false;
                            // 推理结束后重计时，防止长推理完成后被定时关闭立刻关掉（§6.21）
                            view.opened_at = Instant::now();
                            view.lost_focus_since = None;
                            view.lost_focus_ticks = 0;
                            view.result_text = SharedString::from(cleaned.clone());
                            view.result_scroll.scroll_to_bottom();
                            view.status_text = SharedString::from(format!(
                                "{} · {}",
                                i18n::t("Str_PopupDone"),
                                i18n::lang_display_name(&view.target_lang)
                            ));
                            let cfg = view.rt.config_snapshot();
                            if cfg.history_enabled && !cleaned.is_empty() {
                                let eng = view.rt.engine_display_label(&cfg);
                                let src = if src_for_hist.is_empty() {
                                    view.input_state.read(cx).value().to_string()
                                } else {
                                    src_for_hist
                                };
                                history::add_to(
                                    &view.rt.history_path,
                                    &src,
                                    &cleaned,
                                    &view.target_lang,
                                    &view.mode,
                                    &eng,
                                    cfg.history_max_items.max(1) as usize,
                                );
                            }
                            cx.notify();
                        });
                        return;
                    }
                    Ok(TranslateEvent::Error(err)) => {
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen != my_gen {
                                return;
                            }
                            view.streaming = false;
                            view.opened_at = Instant::now();
                            view.result_text = SharedString::from(format!("翻译失败：{err}"));
                            view.status_text = "请求出错，请检查设置或模型状态".into();
                            cx.notify();
                        });
                        return;
                    }
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        let _ = this.update(cx, |view, cx| {
                            if view.job_gen == my_gen && view.streaming {
                                view.streaming = false;
                                view.opened_at = Instant::now();
                                if !acc.is_empty() {
                                    let stripped = translator::strip_preamble(&acc);
                                    let final_txt =
                                        if view.mode == "polish" || view.mode == "explain" {
                                            translator::strip_markdown_bold(&stripped)
                                        } else {
                                            stripped
                                        };
                                    view.result_text = SharedString::from(final_txt);
                                }
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => {
                        if dirty && last_flush.elapsed() >= Duration::from_millis(80) {
                            let acc_snap = acc.clone();
                            let keep = this
                                .update(cx, |view, cx| {
                                    if view.job_gen != my_gen {
                                        return false;
                                    }
                                    let disp = if view.mode == "polish" || view.mode == "explain" {
                                        translator::strip_markdown_bold(&acc_snap)
                                    } else {
                                        acc_snap
                                    };
                                    view.result_text = SharedString::from(disp);
                                    view.result_scroll.scroll_to_bottom();
                                    view.status_text = SharedString::from(i18n::t("Str_PopupTranslating"));
                                    cx.notify();
                                    true
                                })
                                .unwrap_or(false);
                            if !keep {
                                return;
                            }
                            dirty = false;
                            last_flush = Instant::now();
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                    }
                }
            }
        })
        .detach();
    }

    fn toggle_speak_role(&mut self, role: SpeakRole, cx: &mut Context<Self>) {
        if self.speaking_role == Some(role) {
            self.speak_job_gen = self.speak_job_gen.wrapping_add(1);
            speech::stop();
            self.speaking_role = None;
            self.opened_at = Instant::now();
            self.lost_focus_since = None;
            self.lost_focus_ticks = 0;
            self.status_text = "已停止朗读".into();
            cx.notify();
            return;
        }

        let (text, lang_code, speaking_status) = match role {
            SpeakRole::Source => {
                let s = self.input_state.read(cx).value().to_string();
                if s.trim().is_empty() {
                    return;
                }
                let code = translator::detect_tts_lang_code(&s);
                (s, code, "正在朗读原文…")
            }
            SpeakRole::Result => {
                let raw = self.result_text.to_string();
                if raw.trim().is_empty() {
                    return;
                }
                let sanitized = speech::sanitize_for_speech(&raw);
                let body = if sanitized.is_empty() {
                    raw.trim().to_string()
                } else {
                    sanitized
                };
                let source_word = self.input_state.read(cx).value().trim().to_string();
                let speak_text = if translator::is_single_english_word(&source_word)
                    && speech::has_dictionary_structure(&raw)
                {
                    format!("{source_word}. {body}")
                } else {
                    body
                };
                let code = target_lang_to_tts_code(&self.target_lang);
                (speak_text, code, "正在朗读译文…")
            }
        };

        let cfg = self.rt.config_snapshot();
        let voice = cfg.get_tts_voice(lang_code).to_string();
        let en_voice = cfg.get_tts_voice("en").to_string();
        let rate = cfg.tts_rate_percent;

        // 递增朗读代次：通知其他浮窗清除朗读态，并与本浮窗另一侧朗读互斥
        if self.popup_hwnd != 0 {
            let _ = self
                .rt
                .native_tx
                .try_send(NativeEvent::PopupSpeakStarted {
                    hwnd: self.popup_hwnd,
                });
        }
        self.speak_job_gen = self.speak_job_gen.wrapping_add(1);
        let my_gen = self.speak_job_gen;
        self.speaking_role = Some(role);
        self.lost_focus_since = None;
        self.lost_focus_ticks = 0;
        self.status_text = speaking_status.into();
        cx.notify();

        let (done_tx, done_rx) = async_channel::bounded::<Result<(), String>>(1);
        speech::speak_async_for_lang(
            text,
            lang_code.to_string(),
            voice,
            en_voice,
            rate,
            move |res| {
                let _ = done_tx.try_send(res);
            },
        );

        cx.spawn(async move |this, cx| {
            if let Ok(res) = done_rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    if view.speak_job_gen != my_gen {
                        return;
                    }
                    view.speaking_role = None;
                    // 朗读结束后重计时（§6.21）
                    view.opened_at = Instant::now();
                    view.lost_focus_since = None;
                    view.lost_focus_ticks = 0;
                    if let Err(err) = res {
                        view.status_text = SharedString::from(format!("朗读失败：{err}"));
                    } else {
                        view.status_text = "朗读完成".into();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for TranslatePopup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_id = cx.entity_id();
        self.source_scroll.advance(view_id, window);
        self.result_scroll.advance(view_id, window);
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        let cfg = self.rt.config_snapshot();

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        // 将视觉识图阶段收到的原文同步写入 input_state，保证预览区与「复制原文」同步更新（P0-7）
        if let Some(sync_src) = self.pending_source_sync.take() {
            self.input_state.update(cx, |state, cx| {
                state.set_value(sync_src, window, cx);
            });
        }

        let surfaces = compute_popup_surfaces(style.opacity, &pal);
        let src_preview = self.input_state.read(cx).value();
        let can_replace =
            self.source_hwnd != 0 && !self.streaming && !self.result_text.trim().is_empty();
        let has_ocr_png = self.last_ocr_png.is_some();
        let show_source = !cfg.popup_hide_source || self.temp_show_source || self.editing_source;
        let show_mode_tabs = cfg.popup_show_mode_tabs && self.supports_modes;
        let viewport_w = f32::from(window.viewport_size().width);
        let eff_w = if viewport_w > 100.0 {
            viewport_w
        } else {
            cfg.popup_width as f32
        };
        // 窄宽自适应：同时显示模式胶囊与「替换」按钮且浮窗宽 < 520px 时，原文与译文卡头同步缩写「朗读 / 复制」
        let compact_action_labels = show_mode_tabs && can_replace && eff_w < 520.0;

        let header_left = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .children(self.quick_langs.iter().enumerate().map(|(idx, lang)| {
                let lang_owned = lang.clone();
                let active = *lang == self.target_lang;
                let label = i18n::lang_short_label(lang);
                popup_btn(
                    ("popup-qlang", idx),
                    label,
                    if active {
                        PopupBtnVariant::Primary
                    } else {
                        PopupBtnVariant::Secondary
                    },
                    &pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.start_text_job(Some(lang_owned.clone()), cx);
                }))
            }))
            .child(
                popup_btn(
                    "popup-qlang-edit-btn",
                    "+",
                    if self.editing_quick_langs {
                        PopupBtnVariant::Primary
                    } else {
                        PopupBtnVariant::Secondary
                    },
                    &pal,
                )
                .px_2()
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.editing_quick_langs {
                        this.quick_langs_draft = this.quick_langs.clone();
                        this.drawer_anim_gen = this.drawer_anim_gen.wrapping_add(1);
                    }
                    this.editing_quick_langs = !this.editing_quick_langs;
                    cx.notify();
                })),
            )
            .into_any_element();

        let header_right = {
            let icon_radius = pal.pill_radius.min(px(8.0));
            let pin_tip: SharedString = if self.pinned {
                "取消钉住".into()
            } else {
                "钉住浮窗".into()
            };
            let pin_btn = {
                let base = div()
                    .id("popup-pin-btn")
                    .group("popup-pin-btn-group")
                    .flex_shrink_0()
                    .w(px(26.0))
                    .h(px(26.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(icon_radius)
                    .border_1();

                if self.pinned {
                    let hover_bg = pal.accent.opacity(0.88);
                    let active_bg = pal.accent.opacity(0.76);
                    base.bg(pal.accent)
                        .border_color(pal.accent)
                        .hover(move |s| s.bg(hover_bg).border_color(hover_bg))
                        .active(move |s| s.bg(active_bg).border_color(active_bg))
                        .child(
                            svg()
                                .data(PIN_ICON_SVG)
                                .flex_shrink_0()
                                .size(px(13.0))
                                .text_color(pal.accent_fg),
                        )
                } else {
                    let bg = pal.pill_bg.opacity(0.85);
                    let border = pal.border;
                    let hover_bg = pal.accent_soft;
                    let hover_border = pal.accent.opacity(0.48);
                    let hover_fg = pal.accent;
                    let active_bg = pal.accent.opacity(0.24);
                    base.bg(bg)
                        .border_color(border)
                        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                        .active(move |s| s.bg(active_bg).border_color(hover_border))
                        .child(
                            svg()
                                .data(PIN_ICON_SVG)
                                .flex_shrink_0()
                                .size(px(13.0))
                                .text_color(pal.text_secondary)
                                .group_hover("popup-pin-btn-group", move |s| {
                                    s.text_color(hover_fg)
                                }),
                        )
                }
                .tooltip(move |window, cx| Tooltip::new(pin_tip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pinned = !this.pinned;
                    if this.pinned {
                        this.lost_focus_since = None;
                        this.lost_focus_ticks = 0;
                    } else {
                        this.opened_at = Instant::now();
                    }
                    if this.popup_hwnd != 0 {
                        let _ = this.rt.native_tx.try_send(NativeEvent::PopupPinChanged {
                            hwnd: this.popup_hwnd,
                            pinned: this.pinned,
                        });
                    }
                    this.status_text = SharedString::from(if this.pinned {
                        i18n::t("Str_PopupUnpinTip")
                    } else {
                        i18n::t("Str_PopupPinTip")
                    });
                    cx.notify();
                }))
            };

            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(popup_model_badge(
                    "popup-model-badge",
                    self.engine_label.clone(),
                    &pal,
                ))
                .child(pin_btn)
                .child(popup_close_btn(
                    "popup-close-x",
                    &pal,
                    cx.listener(|this, _, window, _| {
                        if this.is_speaking() {
                            speech::stop();
                            this.speaking_role = None;
                        }
                        window.remove_window();
                    }),
                ))
                .into_any_element()
        };

        let source_actions = div()
            .flex()
            .items_center()
            .gap_1()
            .when(has_ocr_png, |row| {
                row.child(
                    popup_btn(
                        "btn-re-ocr",
                        if self.re_ocr_running {
                            "识别中…"
                        } else {
                            "高精度重识"
                        },
                        PopupBtnVariant::Secondary,
                        &pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_offline_re_ocr(cx);
                    })),
                )
            })
            .when(cfg.tts_enabled, |row| {
                let speaking_src = self.speaking_role == Some(SpeakRole::Source);
                let label = if speaking_src {
                    if compact_action_labels {
                        i18n::t("Str_PopupStopShort")
                    } else {
                        i18n::t("Str_PopupSpeakStopTip")
                    }
                } else if compact_action_labels {
                    i18n::t("Str_PopupSpeakShort")
                } else {
                    i18n::t("Str_PopupSpeakSourceTip")
                };
                row.child(
                    popup_btn(
                        "btn-popup-speak-src",
                        label,
                        if speaking_src {
                            PopupBtnVariant::Primary
                        } else {
                            PopupBtnVariant::Secondary
                        },
                        &pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_speak_role(SpeakRole::Source, cx);
                    })),
                )
            })
            .child(
                popup_btn(
                    "btn-copy-src",
                    if compact_action_labels {
                        i18n::t("Str_PopupCopy")
                    } else {
                        i18n::t("Str_PopupCopySourceTip")
                    },
                    PopupBtnVariant::Secondary,
                    &pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let s = this.input_state.read(cx).value().to_string();
                    clipboard::suppress_for(900);
                    if clipboard::try_set_clipboard_text(&s) {
                        this.status_text = SharedString::from(i18n::t("Str_PopupSourceCopied"));
                        cx.notify();
                    }
                })),
            )
            .when(self.editing_source, |row| {
                row.child(
                    popup_btn(
                        "btn-cancel-edit",
                        i18n::t("Str_Cancel"),
                        PopupBtnVariant::Secondary,
                        &pal,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cancel_source_edit(window, cx);
                    })),
                )
            })
            .child(
                popup_btn(
                    "btn-edit-src",
                    if self.editing_source {
                        i18n::t("Str_PopupSubmitTranslate")
                    } else {
                        i18n::t("Str_PopupEdit")
                    },
                    if self.editing_source {
                        PopupBtnVariant::Primary
                    } else {
                        PopupBtnVariant::Secondary
                    },
                    &pal,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.editing_source {
                        this.submit_source_edit(window, cx);
                    } else {
                        this.begin_source_edit(window, cx);
                    }
                })),
            )
            .into_any_element();

        let source_body = if self.editing_source {
            div()
                .w_full()
                .child(Input::new(&self.input_state).cleanable(true))
                .into_any_element()
        } else {
            let src_max_h = cfg.popup_source_max_height.clamp(80.0, 360.0) as f32;
            div()
                .relative()
                .w_full()
                .max_h(px(src_max_h))
                .overflow_hidden()
                .vertical_scrollbar(self.source_scroll.handle())
                .child(
                    div()
                        .id("popup-source-scroll")
                        .w_full()
                        .max_h(px(src_max_h))
                        .overflow_y_scroll()
                        .track_scroll(self.source_scroll.handle())
                        .child(
                            div()
                                .id("popup-source-text-preview")
                                .w_full()
                                .cursor_text()
                                .text_sm()
                                .text_color(pal.text_secondary)
                                .whitespace_normal()
                                .line_height(relative(1.45))
                                .on_scroll(self.source_scroll.wheel_listener(view_id))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                        if event.click_count == 2 {
                                            this.begin_source_edit(window, cx);
                                            cx.stop_propagation();
                                        }
                                    }),
                                )
                                .child(src_preview.clone()),
                        ),
                )
                .into_any_element()
        };

        let dict_word_ctx = if !show_source
            && cfg.word_dict_enabled
            && self.supports_modes
            && self.mode == "translate"
            && translator::is_single_english_word(src_preview.as_ref())
        {
            Some(src_preview.trim().to_string())
        } else {
            None
        };

        let result_title = if let Some(word) = dict_word_ctx {
            format!(
                "{} · {} · {}{}",
                i18n::t("Str_PopupKindTrans"),
                i18n::lang_display_name(&self.target_lang),
                word,
                if self.streaming { "…" } else { "" }
            )
        } else {
            format!(
                "{} · {}{}",
                match self.mode.as_str() {
                    "polish" => i18n::t("Str_PopupKindPolish"),
                    "explain" => i18n::t("Str_PopupKindExplain"),
                    _ => i18n::t("Str_PopupKindTrans"),
                },
                i18n::lang_display_name(&self.target_lang),
                if self.streaming { "…" } else { "" }
            )
        };

        let toggle_source_btn: Option<AnyElement> =
            (cfg.popup_hide_source && !self.editing_source).then(|| {
                let delta_h = (cfg.popup_source_max_height.clamp(80.0, 220.0) as f32) * 0.72 + 46.0;
                let hover_bg = pal.accent_soft;
                let hover_fg = pal.accent;
                div()
                    .id("popup-toggle-source-btn")
                    .flex_shrink_0()
                    .cursor_pointer()
                    .px_1p5()
                    .py_0p5()
                    .rounded(pal.pill_radius.min(px(6.0)))
                    .bg(pal.pill_bg.opacity(0.65))
                    .border_1()
                    .border_color(pal.divider)
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    .child(if show_source {
                        i18n::t("Str_PopupHideSourceBtn")
                    } else {
                        i18n::t("Str_PopupShowSourceBtn")
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.temp_show_source = !this.temp_show_source;
                        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
                            let d = if this.temp_show_source {
                                delta_h
                            } else {
                                -delta_h
                            };
                            win_bridge::adjust_popup_height(hwnd, d);
                            window.bounds_changed(cx);
                            window.refresh();
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            });

        let result_actions = div()
            .flex()
            .items_center()
            .gap_1()
            .when(show_mode_tabs, |row| {
                let seg_radius = pal.pill_radius.min(px(6.0));
                let outer_radius = pal.pill_radius.min(px(8.0));
                row.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .p(px(2.0))
                        .rounded(outer_radius)
                        .bg(pal.pill_bg.opacity(0.85))
                        .border_1()
                        .border_color(pal.divider)
                        .children(
                            [
                                ("translate", i18n::t("Str_PopupModeTranslate")),
                                ("polish", i18n::t("Str_PopupModePolish")),
                                ("explain", i18n::t("Str_PopupModeExplain")),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(idx, (m_key, m_label))| {
                                let active = self.mode == m_key;
                                let hover_bg = pal.accent_soft;
                                let hover_fg = pal.accent;
                                div()
                                    .id(("popup-mode", idx))
                                    .cursor_pointer()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(seg_radius)
                                    .text_xs()
                                    .line_height(relative(1.15))
                                    .whitespace_nowrap()
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .bg(if active {
                                        pal.accent
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .text_color(if active {
                                        pal.accent_fg
                                    } else {
                                        pal.text_secondary
                                    })
                                    .when(!active, move |el| {
                                        el.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    })
                                    .child(m_label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.mode != m_key {
                                            this.mode = m_key.to_string();
                                            let cur_t = this.target_lang.clone();
                                            this.start_text_job(Some(cur_t), cx);
                                        }
                                    }))
                            }),
                        ),
                )
            })
            .when(cfg.tts_enabled, |el| {
                // 朗读按钮高对比保活（§6.27）
                let speaking = self.speaking_role == Some(SpeakRole::Result);
                let label = if speaking {
                    if compact_action_labels {
                        i18n::t("Str_PopupStopShort")
                    } else {
                        i18n::t("Str_PopupSpeakStopTip")
                    }
                } else if compact_action_labels {
                    i18n::t("Str_PopupSpeakShort")
                } else {
                    i18n::t("Str_PopupSpeakStartTip")
                };
                el.child(
                    popup_btn(
                        "btn-popup-speak",
                        label,
                        if speaking {
                            PopupBtnVariant::Primary
                        } else {
                            PopupBtnVariant::Secondary
                        },
                        &pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_speak_role(SpeakRole::Result, cx);
                    })),
                )
            })
            .when(can_replace, |row| {
                let hwnd = self.source_hwnd;
                row.child(
                    popup_btn(
                        "btn-replace-src",
                        i18n::t("Str_PopupReplaceTitle"),
                        PopupBtnVariant::Secondary,
                        &pal,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let text = this.result_text.to_string();
                        if text.trim().is_empty() {
                            return;
                        }
                        cx.background_executor()
                            .spawn(async move {
                                let _ = grabber::replace_selection_in_window(hwnd, &text);
                            })
                            .detach();
                        if this.is_speaking() {
                            speech::stop();
                            this.speaking_role = None;
                        }
                        window.remove_window();
                    })),
                )
            })
            .child(
                popup_btn(
                    "btn-copy-tgt",
                    if compact_action_labels {
                        i18n::t("Str_PopupCopy")
                    } else {
                        i18n::t("Str_PopupCopyTip")
                    },
                    PopupBtnVariant::Primary,
                    &pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let s = this.result_text.to_string();
                    clipboard::suppress_for(900);
                    if clipboard::try_set_clipboard_text(&s) {
                        this.status_text = SharedString::from(i18n::t("Str_PopupCopied"));
                        cx.notify();
                    }
                })),
            )
            .into_any_element();

        let footer_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(self.status_text.clone()),
            )
            .into_any_element();

        let footer_right = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .child(
                popup_btn(
                    "popup-ocr-btn",
                    i18n::t("Str_PopupOcrTitle"),
                    PopupBtnVariant::Secondary,
                    &pal,
                )
                .on_click(cx.listener(|this, _, _, _| {
                    let _ = this
                        .rt
                        .native_tx
                        .try_send(NativeEvent::TriggerOcrTranslate);
                })),
            )
            .child(
                popup_btn(
                    "popup-hist-btn",
                    i18n::t("Str_HistoryTabTranslate"),
                    PopupBtnVariant::Secondary,
                    &pal,
                )
                .on_click(cx.listener(|this, _, _, _| {
                    this.begin_opening_aux_window();
                    let _ = this.rt.native_tx.try_send(NativeEvent::OpenHistory);
                })),
            )
            .child(
                popup_btn(
                    "popup-set-btn",
                    i18n::t("Str_PopupSettingsTip"),
                    PopupBtnVariant::Secondary,
                    &pal,
                )
                .on_click(cx.listener(|this, _, _, _| {
                    this.begin_opening_aux_window();
                    let _ = this.rt.native_tx.try_send(NativeEvent::OpenSettings);
                })),
            )
            .into_any_element();

        let root = popup_root_shell("translate-popup-root", &surfaces, &pal)
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                this.hovered = *hovered;
            }))
            // ---------- 顶栏：左侧语种胶囊 + 宽敞居中拖拽区 + 右侧模型标识/钉住/关闭 ----------
            .child(popup_header_bar(
                surfaces.bar_bg,
                &pal,
                header_left,
                "popup-drag-zone-left",
                None,
                header_right,
            ))
            // ---------- 快捷语种内联编辑抽屉（带过渡展开动画） ----------
            .when(self.editing_quick_langs, |el| {
                let draft_langs = self.quick_langs_draft.clone();
                let drawer_gen = self.drawer_anim_gen;
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .px_3()
                        .py_2()
                        .bg(surfaces.bar_bg)
                        .border_b_1()
                        .border_color(pal.divider)
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child(i18n::t("Str_PopupLangEditHint")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_1()
                                .children(i18n::ALL_TARGET_LANGUAGES.iter().enumerate().map(
                                    |(idx, &lang)| {
                                        let active = draft_langs.iter().any(|l| l == lang);
                                        popup_btn(
                                            ("popup-ql-opt", idx),
                                            i18n::lang_display_name(lang),
                                            if active {
                                                PopupBtnVariant::Primary
                                            } else {
                                                PopupBtnVariant::Secondary
                                            },
                                            &pal,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(pos) = this
                                                .quick_langs_draft
                                                .iter()
                                                .position(|l| l == lang)
                                            {
                                                if this.quick_langs_draft.len() > 1 {
                                                    this.quick_langs_draft.remove(pos);
                                                    cx.notify();
                                                }
                                            } else {
                                                this.quick_langs_draft.push(lang.into());
                                                cx.notify();
                                            }
                                        }))
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_1p5()
                                .child(
                                    popup_btn(
                                        "popup-ql-cancel",
                                        i18n::t("Str_Cancel"),
                                        PopupBtnVariant::Secondary,
                                        &pal,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_quick_langs = false;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    popup_btn(
                                        "popup-ql-save",
                                        i18n::t("Str_Confirm"),
                                        PopupBtnVariant::Primary,
                                        &pal,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let next = this.quick_langs_draft.clone();
                                        match this.rt.update_config(|c| c.quick_languages = next.clone()) {
                                            Ok(_) => {
                                                this.quick_langs = next;
                                            }
                                            Err(e) => {
                                                crate::core::logger::log(format!(
                                                    "save quick_languages failed: {e}"
                                                ));
                                            }
                                        }
                                        this.editing_quick_langs = false;
                                        cx.notify();
                                    })),
                                ),
                        )
                        .with_animation(
                            ("popup-ql-drawer-anim", drawer_gen),
                            motion::panel_reveal_animation(),
                            |el, delta| motion::apply_fade_slide(el, delta, -6.0),
                        ),
                )
            })
            // ---------- 主体：原文区（纯译文模式可隐藏） + 译文滚动区 ----------
            .child(
                popup_body_shell()
                    .when(show_source, |body| {
                        body.child(popup_source_card(
                            "原文",
                            source_actions,
                            source_body,
                            surfaces.src_bg,
                            &pal,
                        ))
                    })
                    .child(popup_result_card(
                        result_title,
                        toggle_source_btn,
                        result_actions,
                        "popup-result-scroll",
                        None,
                        &self.result_scroll,
                        view_id,
                        self.result_text.clone(),
                        surfaces.res_bg,
                        &pal,
                    )),
            )
            // ---------- 底栏：左侧状态与引擎标识 + 右侧辅助入口（截图/历史/设置） ----------
            .child(popup_footer_bar(
                surfaces.bar_bg,
                &pal,
                footer_left,
                footer_right,
            ))
            // ---------- 四边与四角内部外沿临时缩放热区（零外框、不写回配置） ----------
            .children(self.render_resize_handles(cx));

        if self.flash_highlight {
            let accent = pal.accent;
            let flash_gen = self.flash_gen;
            root.border_2()
                .with_animation(
                    ("popup-flash-border", flash_gen),
                    Animation::new(Duration::from_millis(500)),
                    move |el, delta| {
                        let pulse = (delta * std::f32::consts::PI * 3.0).sin().abs();
                        el.border_color(accent.opacity(0.35 + 0.65 * pulse))
                    },
                )
                .into_any_element()
        } else {
            root.into_any_element()
        }
    }
}

impl TranslatePopup {
    fn render_resize_handles(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const EDGE: f32 = 5.0;
        const CORNER: f32 = 10.0;

        let make_handle = |id: &'static str,
                           edge: ResizeEdge,
                           cursor: CursorStyle,
                           position: Box<dyn FnOnce(Stateful<Div>) -> Stateful<Div>>|
         -> AnyElement {
            position(div().id(id).absolute().cursor(cursor))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.opened_at = Instant::now();
                        this.hovered = true;
                        this.lost_focus_since = None;
                        this.lost_focus_ticks = 0;
                        cx.stop_propagation();
                        window.start_window_resize(edge);
                    }),
                )
                .into_any_element()
        };

        vec![
            // 四边 5px 热区（顶部紧贴最外沿 ≤5px，不遮挡顶栏拖动与按钮）
            make_handle(
                "popup-resize-top",
                ResizeEdge::Top,
                CursorStyle::ResizeUpDown,
                Box::new(|d| d.top_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE))),
            ),
            make_handle(
                "popup-resize-bottom",
                ResizeEdge::Bottom,
                CursorStyle::ResizeUpDown,
                Box::new(|d| d.bottom_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE))),
            ),
            make_handle(
                "popup-resize-left",
                ResizeEdge::Left,
                CursorStyle::ResizeLeftRight,
                Box::new(|d| d.left_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE))),
            ),
            make_handle(
                "popup-resize-right",
                ResizeEdge::Right,
                CursorStyle::ResizeLeftRight,
                Box::new(|d| d.right_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE))),
            ),
            // 四角 10×10px 热区（右上角/左上角位于顶栏外沿 padding 12px 之外，不遮挡钉住/关闭按钮）
            make_handle(
                "popup-resize-top-left",
                ResizeEdge::TopLeft,
                CursorStyle::ResizeUpLeftDownRight,
                Box::new(|d| d.top_0().left_0().w(px(CORNER)).h(px(CORNER))),
            ),
            make_handle(
                "popup-resize-top-right",
                ResizeEdge::TopRight,
                CursorStyle::ResizeUpRightDownLeft,
                Box::new(|d| d.top_0().right_0().w(px(CORNER)).h(px(CORNER))),
            ),
            make_handle(
                "popup-resize-bottom-left",
                ResizeEdge::BottomLeft,
                CursorStyle::ResizeUpRightDownLeft,
                Box::new(|d| d.bottom_0().left_0().w(px(CORNER)).h(px(CORNER))),
            ),
            make_handle(
                "popup-resize-bottom-right",
                ResizeEdge::BottomRight,
                CursorStyle::ResizeUpLeftDownRight,
                Box::new(|d| d.bottom_0().right_0().w(px(CORNER)).h(px(CORNER))),
            ),
        ]
    }
}

/// 翻译浮窗外观样板预览参数（与设置页草稿滑块实时联动，不修改持久化配置）
#[derive(Clone, Debug)]
pub struct PopupPreviewSpec {
    pub width: f32,
    pub source_max_height: f32,
    pub result_max_height: f32,
    pub opacity: f32,
    pub font_scale: f32,
    pub preset: crate::styles::StylePreset,
    pub dark: bool,
    pub hide_source: bool,
    pub show_mode_tabs: bool,
    pub engine_label: String,
}

impl PopupPreviewSpec {
    pub fn window_height(&self) -> f32 {
        let res_h = self.result_max_height.clamp(180.0, 640.0);
        if self.hide_source {
            // 纯译文模式：顶部栏 + 译文卡头 + 底部状态栏 + 间距约 132px
            (res_h + 132.0).clamp(280.0, 680.0)
        } else {
            let src_h = self.source_max_height.clamp(80.0, 360.0);
            // 顶部栏 + 原文卡头 + 译文卡头 + 底部状态栏 + 间距约 186px
            (src_h + res_h + 186.0).clamp(360.0, 760.0)
        }
    }
}

const PREVIEW_SAMPLE_SOURCE: &str = "\
QuickTrans is a lightweight offline-first desktop translator designed for instant reading, academic papers, and software documentation.\n\
Select any text anywhere on Windows and press your shortcut to see a clean, low-latency translation without losing your current selection or focus.\n\
When the source text spans multiple paragraphs, the source box caps its height at the configured maximum and reveals a smooth internal scrollbar so long passages never push the translation off screen.\n\
You can also double-click the source text to edit in place, listen to natural speech playback, or capture screenshots with offline OCR.";

const PREVIEW_SAMPLE_RESULT: &str = "\
QuickTrans 是一款轻量级、离线优先的 Windows 划词翻译工具，专为日常阅读、学术论文与技术文档场景打造。\n\
在任意软件中选中文字并按下快捷键，即可在不抢占焦点、不丢失原选区的前提下快速弹出翻译浮窗，保持流畅专注的阅读体验。\n\
当原文或译文内容较长时，原文框与译文框会严格遵循你设定的「最大高度」并在内部显示滚动条，既能完整浏览长段落，又不会把浮窗撑出屏幕边界。\n\
拖动设置页中的「浮窗宽度」「原文框最大高度」「译文框最大高度」「浮窗背景不透明度」以及「界面字体大小」滑块，当前样板浮窗会立即同步变化。\n\
本窗口仅用于外观与尺寸预览，不会发起真实翻译请求；取消或不保存关闭设置页时，原有配置完全不受影响。\n\
你可以通过顶部空白栏拖拽移动此样板窗，或在译文与原文区域内滚动滚轮体验滚动效果。";

/// 纯外观展示用的翻译浮窗样板弹窗
pub struct PopupPreviewWindow {
    spec: PopupPreviewSpec,
    source_scroll: motion::SmoothScroll,
    result_scroll: motion::SmoothScroll,
}

impl PopupPreviewWindow {
    pub fn new(
        spec: PopupPreviewSpec,
        placement: win_bridge::PopupPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let style = AppStyleState {
            preset: spec.preset,
            dark: spec.dark,
            opacity: spec.opacity,
            font_scale: spec.font_scale,
        };
        style.apply_window_font_scale(window);

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, spec.dark);
            let raw_hwnd = hwnd.0 as isize;
            let init_w = placement.logical_w;
            let init_h = placement.logical_h;
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let h = windows::Win32::Foundation::HWND(raw_hwnd as *mut _);
                win_bridge::set_window_ex_no_activate(h, false);
                win_bridge::resize_preview_popup_window(h, init_w, init_h);
                window.bounds_changed(cx);
                window.refresh();
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }

        Self {
            spec,
            source_scroll: motion::SmoothScroll::new(),
            result_scroll: motion::SmoothScroll::new(),
        }
    }

    pub fn update_spec(
        &mut self,
        spec: PopupPreviewSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size_changed = (self.spec.width - spec.width).abs() > 0.5
            || (self.spec.source_max_height - spec.source_max_height).abs() > 0.5
            || (self.spec.result_max_height - spec.result_max_height).abs() > 0.5
            || self.spec.hide_source != spec.hide_source;
        let w = spec.width.clamp(460.0, 840.0);
        let h = spec.window_height();
        self.spec = spec;
        if size_changed
            && let Some(hwnd) = win_bridge::extract_hwnd(window)
        {
            win_bridge::resize_preview_popup_window(hwnd, w, h);
            window.bounds_changed(cx);
        }
        window.refresh();
        cx.notify();
    }
}

impl Render for PopupPreviewWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_id = cx.entity_id();
        self.source_scroll.advance(view_id, window);
        self.result_scroll.advance(view_id, window);
        let style = AppStyleState {
            preset: self.spec.preset,
            dark: self.spec.dark,
            opacity: self.spec.opacity,
            font_scale: self.spec.font_scale,
        };
        style.apply_window_font_scale(window);
        let pal = style.palette();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        let surfaces = compute_popup_surfaces(self.spec.opacity, &pal);
        let src_max_h = self.spec.source_max_height.clamp(80.0, 360.0);
        let res_max_h = self.spec.result_max_height.clamp(180.0, 640.0);
        let compact_labels = self.spec.show_mode_tabs && self.spec.width < 520.0;

        let header_left = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .child(popup_btn("prev-lang-zh", "中", PopupBtnVariant::Primary, &pal))
            .child(popup_btn(
                "prev-lang-en",
                "英",
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .child(popup_btn(
                "prev-lang-ja",
                "日",
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .into_any_element();

        let header_right = {
            let icon_radius = pal.pill_radius.min(px(8.0));
            let pin_preview = div()
                .flex_shrink_0()
                .w(px(26.0))
                .h(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(icon_radius)
                .border_1()
                .bg(pal.pill_bg.opacity(0.85))
                .border_color(pal.border)
                .child(
                    svg()
                        .data(PIN_ICON_SVG)
                        .flex_shrink_0()
                        .size(px(13.0))
                        .text_color(pal.text_secondary),
                );
            let badge_text = if self.spec.engine_label.trim().is_empty() {
                SharedString::from("本地 · 预览模型")
            } else {
                SharedString::from(self.spec.engine_label.clone())
            };
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1p5()
                .child(popup_model_badge("prev-model-badge", badge_text, &pal))
                .child(pin_preview)
                .child(popup_close_btn("prev-close-x", &pal, |_, window, _| {
                    window.remove_window();
                }))
                .into_any_element()
        };

        let source_actions = div()
            .flex()
            .items_center()
            .gap_1()
            .child(popup_btn(
                "prev-spk-src",
                if compact_labels {
                    i18n::t("Str_PopupSpeakShort")
                } else {
                    i18n::t("Str_PopupSpeakSourceTip")
                },
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .child(popup_btn(
                "prev-copy-src",
                if compact_labels {
                    i18n::t("Str_PopupCopy")
                } else {
                    i18n::t("Str_PopupCopySourceTip")
                },
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .child(popup_btn(
                "prev-edit-src",
                i18n::t("Str_PopupEdit"),
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .into_any_element();

        let source_body = div()
            .relative()
            .w_full()
            .max_h(px(src_max_h))
            .overflow_hidden()
            .vertical_scrollbar(self.source_scroll.handle())
            .child(
                div()
                    .id("preview-source-scroll")
                    .w_full()
                    .max_h(px(src_max_h))
                    .overflow_y_scroll()
                    .track_scroll(self.source_scroll.handle())
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(pal.text_secondary)
                            .whitespace_normal()
                            .line_height(relative(1.45))
                            .on_scroll(self.source_scroll.wheel_listener(view_id))
                            .child(PREVIEW_SAMPLE_SOURCE),
                    ),
            )
            .into_any_element();

        let preview_toggle_src = self.spec.hide_source.then(|| {
            div()
                .flex_shrink_0()
                .px_1p5()
                .py_0p5()
                .rounded(pal.pill_radius.min(px(6.0)))
                .bg(pal.pill_bg.opacity(0.65))
                .border_1()
                .border_color(pal.divider)
                .text_xs()
                .text_color(pal.text_secondary)
                .child(i18n::t("Str_PopupShowSourceBtn"))
                .into_any_element()
        });

        let result_actions = div()
            .flex()
            .items_center()
            .gap_1()
            .when(self.spec.show_mode_tabs, |row| {
                let seg_radius = pal.pill_radius.min(px(6.0));
                let outer_radius = pal.pill_radius.min(px(8.0));
                row.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_0p5()
                        .p(px(2.0))
                        .rounded(outer_radius)
                        .bg(pal.pill_bg.opacity(0.85))
                        .border_1()
                        .border_color(pal.divider)
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(seg_radius)
                                .bg(pal.accent)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .child(i18n::t("Str_PopupModeTranslate")),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(seg_radius)
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(i18n::t("Str_PopupModePolish")),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(seg_radius)
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(i18n::t("Str_PopupModeExplain")),
                        ),
                )
            })
            .child(popup_btn(
                "prev-spk-res",
                if compact_labels {
                    i18n::t("Str_PopupSpeakShort")
                } else {
                    i18n::t("Str_PopupSpeakStartTip")
                },
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .child(popup_btn(
                "prev-replace-res",
                i18n::t("Str_PopupReplaceTitle"),
                PopupBtnVariant::Secondary,
                &pal,
            ))
            .child(popup_btn(
                "prev-copy-res",
                if compact_labels {
                    i18n::t("Str_PopupCopy")
                } else {
                    i18n::t("Str_PopupCopyTip")
                },
                PopupBtnVariant::Primary,
                &pal,
            ))
            .into_any_element();

        popup_root_shell("preview-popup-root", &surfaces, &pal)
            // 顶栏（居中宽敞拖拽区 + 右侧模型标识/钉住/关闭）
            .child(popup_header_bar(
                surfaces.bar_bg,
                &pal,
                header_left,
                "preview-drag-left",
                None,
                header_right,
            ))
            // 主体：按纯译文模式动态隐藏/显示原文卡
            .child(
                popup_body_shell()
                    .when(!self.spec.hide_source, |body| {
                        body.child(popup_source_card(
                            format!("原文 · 上限 {:.0} px", src_max_h),
                            source_actions,
                            source_body,
                            surfaces.src_bg,
                            &pal,
                        ))
                    })
                    .child(popup_result_card(
                        format!(
                            "{} · 简体中文 · 上限 {:.0} px",
                            i18n::t("Str_PopupKindTrans"),
                            res_max_h
                        ),
                        preview_toggle_src,
                        result_actions,
                        "preview-result-scroll",
                        Some(res_max_h),
                        &self.result_scroll,
                        view_id,
                        PREVIEW_SAMPLE_RESULT,
                        surfaces.res_bg,
                        &pal,
                    )),
            )
            // 底部状态栏（左侧简洁状态，右侧辅助入口）
            .child(popup_footer_bar(
                surfaces.bar_bg,
                &pal,
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!(
                        "外观预览 · 宽 {:.0}px · {:.0}%",
                        self.spec.width,
                        surfaces.alpha * 100.0
                    ))
                    .into_any_element(),
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(popup_btn(
                        "prev-foot-ocr",
                        i18n::t("Str_PopupOcrTitle"),
                        PopupBtnVariant::Secondary,
                        &pal,
                    ))
                    .child(popup_btn(
                        "prev-foot-hist",
                        i18n::t("Str_HistoryTabTranslate"),
                        PopupBtnVariant::Secondary,
                        &pal,
                    ))
                    .child(popup_btn(
                        "prev-foot-set",
                        i18n::t("Str_PopupSettingsTip"),
                        PopupBtnVariant::Secondary,
                        &pal,
                    ))
                    .into_any_element(),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_source_text;

    #[test]
    fn normalize_source_text_trims_and_collapses_whitespace() {
        assert_eq!(
            normalize_source_text("  Hello   world \n\t QuickTrans  "),
            "Hello world QuickTrans"
        );
        assert_eq!(normalize_source_text("   \t\r\n  "), "");
        assert_eq!(normalize_source_text("你好\u{3000}世界"), "你好 世界");
    }
}
