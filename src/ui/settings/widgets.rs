use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::i18n;
use crate::ui::motion;

use super::SettingsWindow;

pub(super) fn open_external_url(url: &str) {
    let u = url.trim();
    if u.is_empty() {
        return;
    }
    let _ = std::process::Command::new("explorer.exe").arg(u).spawn();
}

pub(super) fn open_dir_in_explorer(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
}

const UI_LANG_OPTS: [(&str, &str); 6] = [
    ("auto", "跟随 Windows 系统"),
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SettingOption {
    pub(super) label: SharedString,
    pub(super) value: String,
    pub(super) tooltip: Option<SharedString>,
}

impl SettingOption {
    pub(super) fn new(label: impl Into<SharedString>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tooltip: None,
        }
    }

    pub(super) fn with_tooltip(
        label: impl Into<SharedString>,
        value: impl Into<String>,
        tooltip: impl Into<SharedString>,
    ) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tooltip: Some(tooltip.into()),
        }
    }
}

impl SelectItem for SettingOption {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let label = self.label.clone();
        if let Some(tip) = self.tooltip.clone() {
            div()
                .id(SharedString::from(format!("select-opt-{}", self.value)))
                .flex_1()
                .min_w_0()
                .truncate()
                .child(label)
                .tooltip(move |window, cx| {
                    let text = tip.clone();
                    Tooltip::element(move |_, _| {
                        div()
                            .max_w(px(440.0))
                            .whitespace_normal()
                            .text_xs()
                            .line_height(relative(1.4))
                            .child(text.clone())
                    })
                    .build(window, cx)
                })
                .into_any_element()
        } else {
            label.into_any_element()
        }
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

pub(super) fn build_ui_lang_options() -> Vec<SettingOption> {
    UI_LANG_OPTS
        .iter()
        .map(|&(code, label)| {
            let text = if code == "auto" {
                i18n::t("Str_P3ThemeSys")
            } else {
                label.to_string()
            };
            SettingOption::new(text, code)
        })
        .collect()
}

pub(super) fn build_target_lang_options() -> Vec<SettingOption> {
    i18n::ALL_TARGET_LANGUAGES
        .iter()
        .map(|&lang| SettingOption::new(i18n::lang_display_name(lang), lang))
        .collect()
}

pub(super) fn build_secondary_lang_options(primary: &str) -> Vec<SettingOption> {
    let mut opts = Vec::with_capacity(i18n::ALL_TARGET_LANGUAGES.len() + 1);
    opts.push(SettingOption::new(i18n::t("Str_Close"), ""));
    for lang in i18n::ALL_TARGET_LANGUAGES {
        if lang != primary {
            opts.push(SettingOption::new(i18n::lang_display_name(lang), lang));
        }
    }
    opts
}

pub(super) fn build_grab_mode_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("自动（推荐）", "auto"),
        SettingOption::new("仅 UIA", "uia"),
        SettingOption::new("仅剪贴板", "clipboard"),
    ]
}

pub(super) fn build_unload_policy_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("常驻不卸载", "never"),
        SettingOption::new("关浮窗即卸载", "onPopupClose"),
        SettingOption::new("闲置定时卸载", "afterMinutes"),
    ]
}

pub(super) fn build_unload_seconds_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new(i18n::t("Str_Dur10s"), "10"),
        SettingOption::new(i18n::t("Str_Dur30s"), "30"),
        SettingOption::new(i18n::t("Str_Dur1m"), "60"),
        SettingOption::new(i18n::t("Str_Dur5m"), "300"),
        SettingOption::new(i18n::t("Str_Dur10m"), "600"),
    ]
}

pub(super) fn unload_seconds_key(secs: i32) -> String {
    crate::core::config::norm_model_unload_seconds(secs).to_string()
}

pub(super) fn build_idle_trim_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new(i18n::t("Str_DurImmediate"), "0"),
        SettingOption::new(i18n::t("Str_Dur10s"), "10"),
        SettingOption::new(i18n::t("Str_Dur30s"), "30"),
        SettingOption::new(i18n::t("Str_Dur1m"), "60"),
        SettingOption::new(i18n::t("Str_Dur5m"), "300"),
    ]
}

pub(super) fn idle_trim_key(secs: i32) -> String {
    crate::core::config::norm_idle_trim_seconds(secs).to_string()
}

pub(super) fn build_history_max_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new(i18n::t("Str_HistMax50"), "50"),
        SettingOption::new(i18n::t("Str_HistMax100Def"), "100"),
        SettingOption::new(i18n::t("Str_HistMax200"), "200"),
        SettingOption::new(i18n::t("Str_HistMax500"), "500"),
        SettingOption::new(i18n::t("Str_HistMax1000"), "1000"),
    ]
}

pub(super) fn history_max_key(count: i32) -> String {
    crate::core::config::norm_history_max_items(count).to_string()
}

pub(super) fn decode_icon_preview(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let img = image::load_from_memory(bytes).ok()?;
    let mut bgra = img
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let frame = image::Frame::new(bgra);
    Some(Arc::new(RenderImage::new(vec![frame])))
}

pub(super) fn rgba_24_to_render_image(rgba: &[u8]) -> Option<Arc<RenderImage>> {
    if rgba.len() != 24 * 24 * 4 {
        return None;
    }
    let mut bgra = rgba.to_vec();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let buf = image::RgbaImage::from_raw(24, 24, bgra)?;
    let frame = image::Frame::new(buf);
    Some(Arc::new(RenderImage::new(vec![frame])))
}

pub(super) fn build_toast_seconds_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("1 秒", "1"),
        SettingOption::new("1.5 秒", "1.5"),
        SettingOption::new("3 秒", "3"),
    ]
}

pub(super) fn toast_seconds_key(sec: f64) -> String {
    match (sec * 10.0).round() as i32 {
        10 => "1",
        15 => "1.5",
        30 => "3",
        _ => "1.5",
    }
    .into()
}

pub(super) fn build_model_sort_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("体积：大 → 小", "size_desc"),
        SettingOption::new("体积：小 → 大", "size_asc"),
        SettingOption::new("名称：A → Z", "name_asc"),
        SettingOption::new("名称：Z → A", "name_desc"),
    ]
}

pub(super) fn normalize_model_sort(order: &str) -> String {
    match order.to_ascii_lowercase().as_str() {
        "size_asc" | "sizeasc" => "size_asc",
        "name_asc" | "nameasc" | "name" => "name_asc",
        "name_desc" | "namedesc" => "name_desc",
        _ => "size_desc",
    }
    .into()
}

pub(super) fn build_api_type_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("OpenAI 兼容", "openai"),
        SettingOption::new("百度翻译", "baidu"),
        SettingOption::new("有道智云", "youdao"),
        SettingOption::new("谷歌免费", "google"),
    ]
}

pub(super) fn normalize_api_type(t: &str) -> String {
    match t.to_ascii_lowercase().as_str() {
        "baidu" => "baidu",
        "youdao" => "youdao",
        "google" => "google",
        _ => "openai",
    }
    .into()
}

pub(super) fn build_ocr_mode_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("仅系统 OCR", "system"),
        SettingOption::new("智能兜底", "smart"),
        SettingOption::new("始终离线 PP-OCR", "offline"),
    ]
}

pub(super) fn build_ocr_idle_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("用完即退 (0s)", "0"),
        SettingOption::new("30 秒退出", "30"),
        SettingOption::new("常驻不退", "-1"),
    ]
}

pub(super) fn ocr_idle_key(sec: i32) -> String {
    match sec {
        0 => "0",
        -1 => "-1",
        _ => "30",
    }
    .into()
}

pub(super) fn build_theme_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new(i18n::t("Str_P3ThemeSys"), "system"),
        SettingOption::new(i18n::t("Str_P3ThemeLight"), "light"),
        SettingOption::new(i18n::t("Str_P3ThemeDark"), "dark"),
    ]
}

const AUTO_CLOSE_SEC_PRESETS: [i32; 5] = [0, 5, 10, 20, 30];
const TIMED_CLOSE_SEC_PRESETS: [i32; 5] = [5, 10, 20, 30, 60];

fn snap_preset_i32(val: i32, presets: &[i32]) -> i32 {
    presets
        .iter()
        .copied()
        .min_by_key(|&p| (p - val).abs())
        .unwrap_or(presets[0])
}

pub(super) fn auto_close_sec_key(sec: i32) -> String {
    snap_preset_i32(sec.max(0), &AUTO_CLOSE_SEC_PRESETS).to_string()
}

pub(super) fn timed_close_sec_key(sec: i32) -> String {
    let eff = if sec <= 0 { 30 } else { sec };
    snap_preset_i32(eff, &TIMED_CLOSE_SEC_PRESETS).to_string()
}

pub(super) fn build_popup_multi_mode_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new(i18n::t("Str_PopupMultiPin"), "pin_to_multi"),
        SettingOption::new(i18n::t("Str_PopupMultiAuto"), "auto_multi"),
    ]
}

pub(super) fn build_auto_close_sec_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("立即 (0 秒)", "0"),
        SettingOption::new("5 秒", "5"),
        SettingOption::new("10 秒", "10"),
        SettingOption::new("20 秒", "20"),
        SettingOption::new("30 秒", "30"),
    ]
}

pub(super) fn build_timed_close_sec_options() -> Vec<SettingOption> {
    vec![
        SettingOption::new("5 秒", "5"),
        SettingOption::new("10 秒", "10"),
        SettingOption::new("20 秒", "20"),
        SettingOption::new("30 秒", "30"),
        SettingOption::new("60 秒", "60"),
    ]
}

pub(super) fn index_of_value(opts: &[SettingOption], val: &str) -> Option<IndexPath> {
    opts.iter()
        .position(|o| o.value == val)
        .map(|row| IndexPath::default().row(row))
}

pub(super) fn parse_numeric_text(raw: &str) -> Option<f32> {
    let cleaned = raw
        .trim()
        .trim_end_matches("px")
        .trim_end_matches("PX")
        .trim_end_matches('%')
        .trim();
    cleaned.parse::<f32>().ok()
}

pub(super) fn make_select(
    opts: Vec<SettingOption>,
    current: &str,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> Entity<SelectState<Vec<SettingOption>>> {
    let idx = index_of_value(&opts, current).or_else(|| {
        if opts.is_empty() {
            None
        } else {
            Some(IndexPath::default().row(0))
        }
    });
    cx.new(|cx| SelectState::new(opts, idx, window, cx))
}

/// 初始化 `Select` 下拉框并订阅其 `SelectEvent::Confirm` 回调（自动跳过 `suppress_input_dirty`）。
pub(super) fn bind_select(
    opts: Vec<SettingOption>,
    current: &str,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
    subs: &mut Vec<Subscription>,
    on_confirm: impl Fn(&mut SettingsWindow, &String, &mut Window, &mut Context<SettingsWindow>)
        + 'static,
) -> Entity<SelectState<Vec<SettingOption>>> {
    let sel = make_select(opts, current, window, cx);
    subs.push(cx.subscribe_in(
        &sel,
        window,
        move |this, _, ev: &SelectEvent<Vec<SettingOption>>, window, cx| {
            if this.suppress_input_dirty {
                return;
            }
            if let SelectEvent::Confirm(Some(val)) = ev {
                on_confirm(this, val, window, cx);
                this.commit_auto_save(Some(window), cx);
            }
        },
    ));
    sel
}

pub(super) struct SliderInputSpec {
    pub(super) min: f32,
    pub(super) max: f32,
    pub(super) step: f32,
    pub(super) initial: f32,
}

/// 初始化「滑块 + 手动数值输入框」并建立双向事件绑定（拖动滑块同步写框；输入框回车/失焦解析并反写滑块）。
pub(super) fn bind_slider_input(
    spec: SliderInputSpec,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
    subs: &mut Vec<Subscription>,
    read_current: impl Fn(&SettingsWindow) -> f32 + 'static,
    apply_value: impl Fn(&mut SettingsWindow, f32, &mut Context<SettingsWindow>) + 'static,
    after_sync: impl Fn(&mut SettingsWindow, &mut Context<SettingsWindow>) + 'static,
) -> (Entity<SliderState>, Entity<InputState>) {
    let slider = cx.new(|_| {
        SliderState::new()
            .min(spec.min)
            .max(spec.max)
            .step(spec.step)
            .default_value(spec.initial)
    });
    let input = cx.new(|cx| {
        InputState::new(window, cx).default_value(format!("{}", spec.initial.round() as i32))
    });

    let apply_rc = Rc::new(apply_value);
    let after_rc = Rc::new(after_sync);

    let input_for_slider = input.clone();
    let apply_slider = apply_rc.clone();
    let after_slider = after_rc.clone();
    subs.push(cx.subscribe_in(
        &slider,
        window,
        move |this, _, ev: &SliderEvent, window, cx| {
            if this.suppress_input_dirty {
                return;
            }
            if let SliderEvent::Change(val) = ev {
                let v = val.end().round().clamp(spec.min, spec.max);
                apply_slider(this, v, cx);
                this.suppress_input_dirty = true;
                input_for_slider.update(cx, |s, cx| {
                    s.set_value(format!("{}", v as i32), window, cx);
                });
                this.suppress_input_dirty = false;
                after_slider(this, cx);
                this.schedule_debounced_save(cx);
                cx.notify();
            }
        },
    ));

    let slider_for_input = slider.clone();
    let input_for_input = input.clone();
    subs.push(cx.subscribe_in(
        &input,
        window,
        move |this, _, ev: &InputEvent, window, cx| {
            if this.suppress_input_dirty {
                return;
            }
            if matches!(ev, InputEvent::Change) {
                this.schedule_debounced_save(cx);
                return;
            }
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let raw = input_for_input.read(cx).value().to_string();
                let v = parse_numeric_text(&raw)
                    .map(|n| n.round().clamp(spec.min, spec.max))
                    .unwrap_or_else(|| read_current(this));
                apply_rc(this, v, cx);
                this.suppress_input_dirty = true;
                slider_for_input.update(cx, |s, cx| s.set_value(v, window, cx));
                input_for_input.update(cx, |s, cx| {
                    s.set_value(format!("{}", v as i32), window, cx);
                });
                this.suppress_input_dirty = false;
                after_rc(this, cx);
                this.commit_auto_save(Some(window), cx);
                cx.notify();
            }
        },
    ));

    (slider, input)
}

pub(super) fn sync_slider_input(
    slider: &Entity<SliderState>,
    input: &Entity<InputState>,
    val: f32,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) {
    slider.update(cx, |s, cx| s.set_value(val, window, cx));
    input.update(cx, |s, cx| {
        s.set_value(format!("{}", val.round() as i32), window, cx)
    });
}

// ===== 工具栏与通用小按钮 =====

pub(super) fn toolbar_outline_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .small()
        .outline()
        .label(label)
        .on_click(on_click)
}

pub(super) fn toolbar_primary_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .small()
        .primary()
        .label(label)
        .on_click(on_click)
}

pub(super) fn compact_outline_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(id)
        .xsmall()
        .outline()
        .label(label)
        .on_click(on_click)
}

// ===== 模型列表外框与卡片项 =====

pub(super) fn model_list_scrollbar(handle: &ScrollHandle) -> Scrollbar {
    Scrollbar::vertical(handle).styles(|s| {
        s.track(|t| t.width(px(8.0)))
            .thumb(|th| th.width(px(4.0)).inset(px(2.0)))
    })
}

pub(super) fn render_model_list_frame(
    scroll_id: &'static str,
    height_px: f32,
    scroll: &motion::SmoothScroll,
    view_id: EntityId,
    empty_text: impl Into<SharedString>,
    items: Vec<AnyElement>,
    pal: &crate::styles::Palette,
) -> AnyElement {
    if items.is_empty() {
        return div()
            .w_full()
            .max_w(px(520.0))
            .p_3()
            .rounded(px(9.0))
            .bg(pal.card_elevated_bg)
            .border_1()
            .border_color(pal.border)
            .text_xs()
            .text_color(pal.text_muted)
            .child(empty_text.into())
            .into_any_element();
    }

    div()
        .relative()
        .w_full()
        .max_w(px(520.0))
        .h(px(height_px))
        .rounded(px(9.0))
        .bg(pal.window_bg)
        .border_1()
        .border_color(pal.border)
        .overflow_hidden()
        .on_scroll(|_, _, cx| cx.stop_propagation())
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
                        .p_1p5()
                        .pr_2p5()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .on_scroll(scroll.wheel_listener(view_id))
                        .children(items),
                ),
        )
        .child(model_list_scrollbar(scroll.handle()))
        .into_any_element()
}

pub(super) fn render_list_item_card(
    id: impl Into<ElementId>,
    is_active: bool,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    actions: Vec<AnyElement>,
    pal: &crate::styles::Palette,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(px(7.0))
        .bg(if is_active {
            pal.accent_soft
        } else {
            pal.card_elevated_bg
        })
        .border_1()
        .border_color(if is_active { pal.accent } else { pal.border })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(relative(1.25))
                        .truncate()
                        .child(title.into()),
                )
                .when_some(subtitle, |col, sub| {
                    col.child(
                        div()
                            .text_xs()
                            .line_height(relative(1.2))
                            .text_color(pal.text_muted)
                            .truncate()
                            .child(sub),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .children(actions),
        )
        .into_any_element()
}

// ===== 通用设置行 / 卡片 / 选择框 / 胶囊组渲染组件 =====

impl SettingsWindow {
    pub(super) fn render_label_with_tip(
        id: &'static str,
        title: SharedString,
        default_hint: Option<SharedString>,
        tip: SharedString,
        pal: &crate::styles::Palette,
    ) -> AnyElement {
        let has_tip = !tip.trim().is_empty();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_primary)
                    .child(title),
            )
            .when_some(default_hint, |el, def| {
                el.child(div().text_xs().text_color(pal.text_muted).child(def))
            })
            .when(has_tip, |el| {
                let tip_for_closure = tip.clone();
                el.child(
                    div()
                        .flex_shrink_0()
                        .w(px(15.0))
                        .h(px(15.0))
                        .rounded_full()
                        .bg(pal.pill_bg)
                        .text_color(pal.text_muted)
                        .text_xs()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child("?"),
                )
                .tooltip(move |window, cx| {
                    let text = tip_for_closure.clone();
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
            .into_any_element()
    }

    pub(super) fn render_row(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        control: AnyElement,
        pal: &crate::styles::Palette,
    ) -> impl IntoElement {
        self.render_row_with_status(id, title, tip, None, control, pal)
    }

    pub(super) fn render_row_with_amber_status(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        amber_msg: Option<SharedString>,
        dark: bool,
        control: AnyElement,
        pal: &crate::styles::Palette,
    ) -> impl IntoElement {
        let title_ss = title.into();
        let tip_ss = tip.into();
        let amber_fg: Hsla = if dark {
            rgb(0xFBBF24).into()
        } else {
            rgb(0xB45309).into()
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_w_0()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(pal.divider)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(Self::render_label_with_tip(id, title_ss, None, tip_ss, pal))
                    .when_some(amber_msg, |el, msg| {
                        el.child(
                            div()
                                .text_xs()
                                .line_height(relative(1.45))
                                .text_color(amber_fg)
                                .whitespace_normal()
                                .child(msg),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
    }

    pub(super) fn render_row_with_status(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        status: Option<(SharedString, bool)>,
        control: AnyElement,
        pal: &crate::styles::Palette,
    ) -> impl IntoElement {
        let title_ss = title.into();
        let tip_ss = tip.into();
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_w_0()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(pal.divider)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(Self::render_label_with_tip(id, title_ss, None, tip_ss, pal))
                    .when_some(status, |el, (msg, is_warn)| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(if is_warn {
                                    rgb(0xE11D48).into()
                                } else {
                                    pal.text_muted
                                })
                                .whitespace_normal()
                                .child(msg),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
    }

    pub(super) fn render_stacked_row(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        tip: impl Into<SharedString>,
        control: AnyElement,
        pal: &crate::styles::Palette,
    ) -> impl IntoElement {
        let title_ss = title.into();
        let tip_ss = tip.into();
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap_2()
            .py_2()
            .border_b_1()
            .border_color(pal.divider)
            .child(Self::render_label_with_tip(id, title_ss, None, tip_ss, pal))
            .child(control)
    }

    /// 统一滑块行：左侧标题 + 浅色小字默认值 + 悬停说明；右侧滑块（主题强调色轨道）+ 独立可编辑数值框 + 单位
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_slider_row(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        default_value_text: &str,
        tip: impl Into<SharedString>,
        slider: &Entity<SliderState>,
        input: &Entity<InputState>,
        unit: &'static str,
        pal: &crate::styles::Palette,
    ) -> impl IntoElement {
        let default_label =
            SharedString::from(i18n::format("Str_DefaultValFmt", &[default_value_text]));
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .min_w_0()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(pal.divider)
            .child(
                div().flex_1().min_w_0().child(Self::render_label_with_tip(
                    id,
                    title.into(),
                    Some(default_label),
                    tip.into(),
                    pal,
                )),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .w(px(164.0))
                            .child(Slider::new(slider).horizontal()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(72.0))
                                    .bg(pal.card_elevated_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .rounded(px(6.0))
                                    .child(Input::new(input).small().appearance(false)),
                            )
                            .child(
                                div()
                                    .w(px(20.0))
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(unit),
                            ),
                    ),
            )
    }

    pub(super) fn render_select_box(
        sel: &Entity<SelectState<Vec<SettingOption>>>,
        width_px: f32,
        disabled: bool,
    ) -> AnyElement {
        div()
            .w(px(width_px))
            .when(disabled, |el| el.opacity(0.55))
            .child(Select::new(sel).disabled(disabled))
            .into_any_element()
    }

    pub(super) fn render_select_box_with_menu_width(
        sel: &Entity<SelectState<Vec<SettingOption>>>,
        width_px: f32,
        menu_width_px: f32,
        disabled: bool,
    ) -> AnyElement {
        div()
            .w(px(width_px))
            .when(disabled, |el| el.opacity(0.55))
            .child(
                Select::new(sel)
                    .menu_width(px(menu_width_px))
                    .disabled(disabled),
            )
            .into_any_element()
    }

    pub(super) fn render_pill_group<T: Copy + PartialEq + 'static>(
        &self,
        id_prefix: &'static str,
        options: &[(T, &'static str)],
        current: T,
        pal: &crate::styles::Palette,
        on_pick: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cb = Arc::new(on_pick);
        div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(options.iter().enumerate().map(|(idx, &(val, label))| {
                let active = val == current;
                let cb_i = cb.clone();
                div()
                    .id((id_prefix, idx))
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
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cb_i(this, val, window, cx);
                    }))
            }))
            .into_any_element()
    }

    pub(super) fn render_card(
        &self,
        title: &str,
        pal: &crate::styles::Palette,
        body: AnyElement,
    ) -> impl IntoElement {
        self.render_card_with_action(title, None, pal, body)
    }

    pub(super) fn render_card_with_action(
        &self,
        title: &str,
        action: Option<AnyElement>,
        pal: &crate::styles::Palette,
        body: AnyElement,
    ) -> impl IntoElement + use<> {
        div()
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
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
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .child(title.to_string()),
                    )
                    .when_some(action, |row, act| row.child(act)),
            )
            .child(body)
    }
}
