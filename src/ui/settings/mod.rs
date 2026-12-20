mod about;
mod api;
mod appearance;
mod engine;
mod general;
mod ocr_tts;
mod widgets;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::select::SelectState;
use gpui_kit::component::slider::SliderState;
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core::config::{AppConfig, POPUP_OPACITY_MAX, POPUP_OPACITY_MIN};
use crate::core::{i18n, updater};
use crate::engine::gguf::{self, ModelInfo};
use crate::engine::ocr_worker::{self, OcrModelSetInfo};
use crate::platform::{dnd, speech};
use crate::state::{AppRuntime, GlobalRuntime};
use crate::styles::AppStyleState;
use crate::ui::motion;
use crate::ui::popup::PopupPreviewWindow;
use crate::win_bridge::{self, NativeEvent};

use widgets::{
    auto_close_sec_key, bind_select, bind_slider_input, build_api_type_options,
    build_auto_close_sec_options, build_grab_mode_options, build_history_max_options,
    build_idle_trim_options, build_model_sort_options, build_ocr_idle_options,
    build_ocr_mode_options, build_popup_multi_mode_options, build_secondary_lang_options,
    build_target_lang_options,
    build_theme_options, build_timed_close_sec_options, build_toast_seconds_options,
    build_ui_lang_options, build_unload_policy_options, build_unload_seconds_options,
    decode_icon_preview, history_max_key, idle_trim_key, normalize_api_type, normalize_model_sort,
    ocr_idle_key, parse_numeric_text, sync_slider_input, timed_close_sec_key, toast_seconds_key,
    toolbar_outline_btn, toolbar_primary_btn, unload_seconds_key, SettingOption, SliderInputSpec,
};

const NAV_TAB_KEYS: [&str; 6] = [
    "Str_NavGeneral",
    "Str_NavModel",
    "Str_NavApi",
    "Str_NavOcrTts",
    "Str_NavPopup",
    "Str_NavAbout",
];

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum AutoSaveState {
    Idle,
    Pending,
    JustSaved,
    Undone,
    Failed,
}

/// 正式版 6 分页数据驱动设置中心（完整绑定 AppConfig + 即时自动保存 + 撤销本次修改）
pub struct SettingsWindow {
    rt: Arc<AppRuntime>,
    active_nav: usize,
    initial_snapshot: AppConfig,
    last_saved: AppConfig,
    draft: AppConfig,
    save_state: AutoSaveState,
    save_error: Option<String>,
    debounce_gen: u64,
    saved_badge_gen: u64,
    suppress_input_dirty: bool,
    selects_dirty: bool,
    tts_selects_dirty: bool,
    status_hint: Option<SharedString>,
    update_status: Option<SharedString>,
    available_update: Option<updater::UpdateInfo>,
    update_downloading: bool,
    update_ready_restart: bool,
    api_testing: bool,
    api_test_status: Option<SharedString>,
    tts_selected_lang: String,

    // 模型与系统探测缓存
    text_models: Vec<ModelInfo>,
    vision_models: Vec<ModelInfo>,
    ocr_models: Vec<OcrModelSetInfo>,
    gpu_probing: bool,
    capsule_toast: Option<(SharedString, bool)>,
    capsule_toast_gen: u64,
    hotkey_probe_cache: RefCell<HashMap<String, Option<(String, bool)>>>,
    focused_hotkey_slot: Option<usize>,
    voices: Vec<speech::VoiceEntry>,
    voices_refreshing: bool,
    tts_natural_fallback_notice: bool,
    running_apps: Vec<dnd::RunningAppInfo>,
    running_app_icons: HashMap<String, Arc<RenderImage>>,
    running_apps_scroll: motion::SmoothScroll,

    // 文本输入框状态
    hk_translate: Entity<InputState>,
    hk_ocr: Entity<InputState>,
    hk_ocr_copy: Entity<InputState>,
    hk_replace: Entity<InputState>,
    blacklist_input: Entity<InputState>,
    api_profile_name: Entity<InputState>,
    api_base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    api_model: Entity<InputState>,

    // 下拉选择栏状态（所有 3+ 选项设置）
    ui_lang_select: Entity<SelectState<Vec<SettingOption>>>,
    target_lang_select: Entity<SelectState<Vec<SettingOption>>>,
    secondary_lang_select: Entity<SelectState<Vec<SettingOption>>>,
    grab_mode_select: Entity<SelectState<Vec<SettingOption>>>,
    history_max_select: Entity<SelectState<Vec<SettingOption>>>,
    idle_memory_trim_select: Entity<SelectState<Vec<SettingOption>>>,
    unload_policy_select: Entity<SelectState<Vec<SettingOption>>>,
    unload_seconds_select: Entity<SelectState<Vec<SettingOption>>>,
    unload_toast_sec_select: Entity<SelectState<Vec<SettingOption>>>,
    model_sort_select: Entity<SelectState<Vec<SettingOption>>>,
    ocr_model_sort_select: Entity<SelectState<Vec<SettingOption>>>,
    api_type_select: Entity<SelectState<Vec<SettingOption>>>,
    ocr_mode_select: Entity<SelectState<Vec<SettingOption>>>,
    ocr_idle_select: Entity<SelectState<Vec<SettingOption>>>,
    ocr_toast_sec_select: Entity<SelectState<Vec<SettingOption>>>,
    tts_lang_select: Entity<SelectState<Vec<SettingOption>>>,
    tts_voice_select: Entity<SelectState<Vec<SettingOption>>>,
    theme_select: Entity<SelectState<Vec<SettingOption>>>,
    popup_multi_mode_select: Entity<SelectState<Vec<SettingOption>>>,
    auto_close_sec_select: Entity<SelectState<Vec<SettingOption>>>,
    timed_close_sec_select: Entity<SelectState<Vec<SettingOption>>>,

    // 托盘图标缩略图预览缓存（1-4 内置 + 自定义）
    builtin_icon_previews: [Option<Arc<RenderImage>>; 4],
    custom_icon_preview: Option<Arc<RenderImage>>,

    // 滑块 + 独立数值输入框
    opacity_slider: Entity<SliderState>,
    opacity_input: Entity<InputState>,
    width_slider: Entity<SliderState>,
    width_input: Entity<InputState>,
    tts_rate_slider: Entity<SliderState>,
    tts_rate_input: Entity<InputState>,
    font_scale_slider: Entity<SliderState>,
    font_scale_input: Entity<InputState>,
    src_max_h_slider: Entity<SliderState>,
    src_max_h_input: Entity<InputState>,
    res_max_h_slider: Entity<SliderState>,
    res_max_h_input: Entity<InputState>,

    scroll_handle: motion::SmoothScroll,
    model_list_scroll: motion::SmoothScroll,
    ocr_list_scroll: motion::SmoothScroll,
    nav_anim_gen: u64,
    preview_popup: Option<AnyWindowHandle>,
    preview_view: Option<Entity<PopupPreviewWindow>>,
    _subs: Vec<Subscription>,
}

impl SettingsWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rt = cx.global::<GlobalRuntime>().0.clone();
        let cfg = rt.config_snapshot();

        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            let dark = cx.global::<AppStyleState>().dark;
            win_bridge::register_aux_hwnd(hwnd);
            win_bridge::apply_window_icons(hwnd);
            win_bridge::apply_win11_dwm(hwnd, dark);
        }

        let hk_translate = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 Ctrl+Q")
                .default_value(cfg.hotkey.clone())
        });
        let hk_ocr = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 Alt+S")
                .default_value(cfg.ocr_hotkey.clone())
        });
        let hk_ocr_copy = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空禁用，例如 Alt+C")
                .default_value(cfg.ocr_copy_hotkey.clone())
        });
        let hk_replace = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如 Alt+T")
                .default_value(cfg.replace_hotkey.clone())
        });
        let blacklist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("逗号分隔进程名，例如 YuanShen, Weixin")
                .default_value(cfg.dnd_blacklist_processes.join(", "))
        });

        let api_profile_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("配置名，例如 DeepSeek")
                .default_value(if cfg.active_profile.is_empty() {
                    "默认接口".to_string()
                } else {
                    cfg.active_profile.clone()
                })
        });
        let api_base_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.deepseek.com/v1")
                .default_value(cfg.api_base_url.clone())
        });
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("sk-...（百度/有道填 appid:密钥）")
                .default_value(cfg.api_key.clone())
        });
        let api_model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("deepseek-chat")
                .default_value(cfg.api_model.clone())
        });

        let mut subs = Vec::with_capacity(48);

        // ===== 下拉选择栏初始化与订阅绑定 =====
        let ui_lang_select = bind_select(
            build_ui_lang_options(),
            &cfg.ui_language,
            window,
            cx,
            &mut subs,
            |this, code, window, cx| {
                let prev_code = this.draft.ui_language.clone();
                let prev_default_target = i18n::default_target_language_for_ui(&prev_code);
                let prev_default_quick = i18n::default_quick_languages_for_ui(&prev_code);

                this.draft.ui_language = code.clone();
                i18n::apply(code);

                // §6.18 / §6.26: 切换界面语言时自动联动默认目标语言、反向目标语言与快捷语种
                let new_default_target = i18n::default_target_language_for_ui(code);
                if this.draft.target_language.is_empty()
                    || this.draft.target_language == prev_default_target
                {
                    this.draft.target_language = new_default_target.into();
                }
                if this.draft.secondary_target_language == this.draft.target_language {
                    this.draft.secondary_target_language = if this.draft.target_language == "英语" {
                        "简体中文".into()
                    } else {
                        "英语".into()
                    };
                }
                if this.draft.quick_languages.is_empty()
                    || this.draft.quick_languages == prev_default_quick
                {
                    this.draft.quick_languages = i18n::default_quick_languages_for_ui(code);
                }
                this.sync_all_selects(window, cx);
                this.rt.refresh_tray();
                cx.refresh_windows();
                cx.notify();
            },
        );

        let target_lang_select = bind_select(
            build_target_lang_options(),
            &cfg.target_language,
            window,
            cx,
            &mut subs,
            |this, lang, window, cx| {
                this.draft.target_language = lang.clone();
                if this.draft.secondary_target_language == this.draft.target_language {
                    this.draft.secondary_target_language.clear();
                    this.draft.auto_direction = false;
                }
                this.sync_secondary_lang_select(window, cx);
                cx.notify();
            },
        );

        let secondary_lang_select = bind_select(
            build_secondary_lang_options(&cfg.target_language),
            &cfg.secondary_target_language,
            window,
            cx,
            &mut subs,
            |this, lang, _, cx| {
                if lang.is_empty() || lang == &this.draft.target_language {
                    this.draft.secondary_target_language.clear();
                    this.draft.auto_direction = false;
                } else {
                    this.draft.secondary_target_language = lang.clone();
                    this.draft.auto_direction = true;
                }
                cx.notify();
            },
        );

        let grab_mode_select = bind_select(
            build_grab_mode_options(),
            &cfg.grab_mode,
            window,
            cx,
            &mut subs,
            |this, mode, _, cx| {
                this.draft.grab_mode = mode.clone();
                cx.notify();
            },
        );

        let history_max_select = bind_select(
            build_history_max_options(),
            &history_max_key(cfg.history_max_items),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(n) = val.parse::<i32>() {
                    this.draft.history_max_items =
                        crate::core::config::norm_history_max_items(n);
                    cx.notify();
                }
            },
        );

        let idle_memory_trim_select = bind_select(
            build_idle_trim_options(),
            &idle_trim_key(cfg.idle_memory_trim_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<i32>() {
                    this.draft.idle_memory_trim_seconds =
                        crate::core::config::norm_idle_trim_seconds(sec);
                    cx.notify();
                }
            },
        );

        let is_vision = cfg.is_vision_work_mode();
        let active_policy = if is_vision {
            cfg.vision_unload_policy.as_str()
        } else {
            cfg.unload_policy.as_str()
        };
        let active_secs = if is_vision {
            cfg.vision_unload_seconds
        } else {
            cfg.unload_seconds
        };
        let active_sort = if is_vision {
            normalize_model_sort(&cfg.vision_model_sort_order)
        } else {
            normalize_model_sort(&cfg.model_sort_order)
        };

        let unload_policy_select = bind_select(
            build_unload_policy_options(),
            active_policy,
            window,
            cx,
            &mut subs,
            |this, policy, _, cx| {
                if this.draft.is_vision_work_mode() {
                    this.draft.vision_unload_policy = policy.clone();
                } else {
                    this.draft.unload_policy = policy.clone();
                }
                cx.notify();
            },
        );

        let unload_seconds_select = bind_select(
            build_unload_seconds_options(),
            &unload_seconds_key(active_secs),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(secs) = val.parse::<i32>() {
                    let norm = crate::core::config::norm_model_unload_seconds(secs);
                    if this.draft.is_vision_work_mode() {
                        this.draft.vision_unload_seconds = norm;
                        this.draft.vision_unload_minutes = norm as f64 / 60.0;
                    } else {
                        this.draft.unload_seconds = norm;
                        this.draft.unload_minutes = norm as f64 / 60.0;
                    }
                    cx.notify();
                }
            },
        );

        let unload_toast_sec_select = bind_select(
            build_toast_seconds_options(),
            &toast_seconds_key(cfg.model_unload_toast_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<f64>() {
                    this.draft.model_unload_toast_seconds = sec;
                    cx.notify();
                }
            },
        );

        let model_sort_select = bind_select(
            build_model_sort_options(),
            &active_sort,
            window,
            cx,
            &mut subs,
            |this, order, _, cx| {
                if this.draft.is_vision_work_mode() {
                    this.draft.vision_model_sort_order = order.clone();
                    gguf::sort_models(&mut this.vision_models, order);
                } else {
                    this.draft.model_sort_order = order.clone();
                    gguf::sort_models(&mut this.text_models, order);
                }
                cx.notify();
            },
        );

        let ocr_model_sort_select = bind_select(
            build_model_sort_options(),
            &normalize_model_sort(&cfg.ocr_model_sort_order),
            window,
            cx,
            &mut subs,
            |this, order, _, cx| {
                this.draft.ocr_model_sort_order = order.clone();
                ocr_worker::sort_ocr_models(&mut this.ocr_models, order);
                cx.notify();
            },
        );

        let api_type_select = bind_select(
            build_api_type_options(),
            &normalize_api_type(&cfg.api_type),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                this.draft.api_type = val.clone();
                cx.notify();
            },
        );

        let ocr_mode_select = bind_select(
            build_ocr_mode_options(),
            &cfg.ocr_engine_mode,
            window,
            cx,
            &mut subs,
            |this, val, window, cx| {
                if !this.draft.engine.eq_ignore_ascii_case("api")
                    && this.draft.is_vision_work_mode()
                {
                    this.suppress_input_dirty = true;
                    let cur = this.draft.ocr_engine_mode.clone();
                    this.ocr_mode_select
                        .update(cx, |s, cx| s.set_selected_value(&cur, window, cx));
                    this.suppress_input_dirty = false;
                    return;
                }
                this.draft.ocr_engine_mode = val.clone();
                cx.notify();
            },
        );

        let ocr_idle_select = bind_select(
            build_ocr_idle_options(),
            &ocr_idle_key(cfg.ocr_idle_unload_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<i32>() {
                    this.draft.ocr_idle_unload_seconds = sec;
                    cx.notify();
                }
            },
        );

        let ocr_toast_sec_select = bind_select(
            build_toast_seconds_options(),
            &toast_seconds_key(cfg.ocr_copy_toast_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<f64>() {
                    this.draft.ocr_copy_toast_seconds = sec;
                    cx.notify();
                }
            },
        );

        let tts_lang_select = bind_select(
            vec![
                SettingOption::new("ZH", "zh"),
                SettingOption::new("EN", "en"),
            ],
            "zh",
            window,
            cx,
            &mut subs,
            |this, lang, window, cx| {
                this.tts_selected_lang = lang.clone();
                this.sync_tts_voice_select(false, window, cx);
                cx.notify();
            },
        );

        let tts_voice_select = bind_select(
            Vec::new(),
            "",
            window,
            cx,
            &mut subs,
            |this, voice_name, _, cx| {
                if !voice_name.is_empty() {
                    let lang = this.tts_selected_lang.clone();
                    this.draft.set_tts_voice(&lang, voice_name);
                    cx.notify();
                }
            },
        );

        let theme_select = bind_select(
            build_theme_options(),
            &cfg.theme,
            window,
            cx,
            &mut subs,
            |this, theme, window, cx| {
                this.draft.theme = theme.clone();
                this.apply_visual_preview(window, cx);
                cx.notify();
            },
        );

        let popup_multi_mode_select = bind_select(
            build_popup_multi_mode_options(),
            &cfg.popup_multi_mode,
            window,
            cx,
            &mut subs,
            |this, mode, _, cx| {
                this.draft.popup_multi_mode = mode.clone();
                cx.notify();
            },
        );

        let auto_close_sec_select = bind_select(
            build_auto_close_sec_options(),
            &auto_close_sec_key(cfg.popup_auto_close_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<i32>() {
                    this.draft.popup_auto_close_seconds = sec;
                    cx.notify();
                }
            },
        );

        let timed_close_sec_select = bind_select(
            build_timed_close_sec_options(),
            &timed_close_sec_key(cfg.popup_timed_close_seconds),
            window,
            cx,
            &mut subs,
            |this, val, _, cx| {
                if let Ok(sec) = val.parse::<i32>() {
                    this.draft.popup_timed_close_seconds = sec;
                    cx.notify();
                }
            },
        );

        let builtin_icon_previews = [
            decode_icon_preview(win_bridge::builtin_tray_icon_bytes(1)),
            decode_icon_preview(win_bridge::builtin_tray_icon_bytes(2)),
            decode_icon_preview(win_bridge::builtin_tray_icon_bytes(3)),
            decode_icon_preview(win_bridge::builtin_tray_icon_bytes(4)),
        ];
        let custom_icon_preview = if !cfg.custom_tray_icon_path.trim().is_empty() {
            fs::read(&cfg.custom_tray_icon_path)
                .ok()
                .and_then(|b| decode_icon_preview(&b))
        } else {
            None
        };

        // ===== 滑块 + 独立数值输入框双向绑定 =====
        let min_op_pct = (POPUP_OPACITY_MIN * 100.0).round() as f32;
        let max_op_pct = (POPUP_OPACITY_MAX * 100.0).round() as f32;
        let (opacity_slider, opacity_input) = bind_slider_input(
            SliderInputSpec {
                min: min_op_pct,
                max: max_op_pct,
                step: 1.0,
                initial: (cfg.popup_opacity * 100.0)
                    .round()
                    .clamp(min_op_pct as f64, max_op_pct as f64) as f32,
            },
            window,
            cx,
            &mut subs,
            |this| (this.draft.popup_opacity * 100.0).round() as f32,
            |this, pct, cx| {
                let v = (pct as f64 / 100.0).clamp(POPUP_OPACITY_MIN, POPUP_OPACITY_MAX);
                if (this.draft.popup_opacity - v).abs() > 1e-4 {
                    this.draft.popup_opacity = v;
                    cx.global_mut::<AppStyleState>().opacity = v as f32;
                    cx.refresh_windows();
                }
            },
            |this, cx| this.sync_preview_popup(cx),
        );

        let (width_slider, width_input) = bind_slider_input(
            SliderInputSpec {
                min: 460.0,
                max: 840.0,
                step: 10.0,
                initial: cfg.popup_width.clamp(460.0, 840.0) as f32,
            },
            window,
            cx,
            &mut subs,
            |this| this.draft.popup_width.round() as f32,
            |this, val, _| {
                if (this.draft.popup_width - val as f64).abs() > 0.5 {
                    this.draft.popup_width = val as f64;
                }
            },
            |this, cx| this.sync_preview_popup(cx),
        );

        let (tts_rate_slider, tts_rate_input) = bind_slider_input(
            SliderInputSpec {
                min: -50.0,
                max: 100.0,
                step: 5.0,
                initial: (cfg.tts_rate_percent as f32).clamp(-50.0, 100.0),
            },
            window,
            cx,
            &mut subs,
            |this| this.draft.tts_rate_percent as f32,
            |this, val, _| {
                let v = val as i32;
                if this.draft.tts_rate_percent != v {
                    this.draft.tts_rate_percent = v;
                }
            },
            |_, _| {},
        );

        let (font_scale_slider, font_scale_input) = bind_slider_input(
            SliderInputSpec {
                min: 85.0,
                max: 135.0,
                step: 5.0,
                initial: (cfg.ui_font_scale * 100.0).round().clamp(85.0, 135.0) as f32,
            },
            window,
            cx,
            &mut subs,
            |this| (this.draft.ui_font_scale * 100.0).round() as f32,
            |this, pct, cx| {
                let scale = (pct / 100.0) as f64;
                if (this.draft.ui_font_scale - scale).abs() > 1e-4 {
                    this.draft.ui_font_scale = scale;
                    let (preset, dark) = {
                        let st = cx.global_mut::<AppStyleState>();
                        st.font_scale = scale as f32;
                        (st.preset, st.dark)
                    };
                    AppStyleState::apply_to_gpui_theme(preset, dark, cx);
                    cx.refresh_windows();
                }
            },
            |this, cx| this.sync_preview_popup(cx),
        );

        let (src_max_h_slider, src_max_h_input) = bind_slider_input(
            SliderInputSpec {
                min: 80.0,
                max: 360.0,
                step: 10.0,
                initial: cfg.popup_source_max_height.clamp(80.0, 360.0) as f32,
            },
            window,
            cx,
            &mut subs,
            |this| this.draft.popup_source_max_height.round() as f32,
            |this, val, _| {
                if (this.draft.popup_source_max_height - val as f64).abs() > 0.5 {
                    this.draft.popup_source_max_height = val as f64;
                }
            },
            |this, cx| this.sync_preview_popup(cx),
        );

        let (res_max_h_slider, res_max_h_input) = bind_slider_input(
            SliderInputSpec {
                min: 180.0,
                max: 640.0,
                step: 20.0,
                initial: cfg.popup_result_max_height.clamp(180.0, 640.0) as f32,
            },
            window,
            cx,
            &mut subs,
            |this| this.draft.popup_result_max_height.round() as f32,
            |this, val, _| {
                if (this.draft.popup_result_max_height - val as f64).abs() > 0.5 {
                    this.draft.popup_result_max_height = val as f64;
                }
            },
            |this, cx| this.sync_preview_popup(cx),
        );

        // 订阅全部文本 InputState 变更：停手 350ms 防抖或失焦/回车立即自动保存
        // 热键框获得焦点期间临时挂起本软件自身全局热键，避免录制/互换时被自身热键拦截
        for (slot, hk_entity) in [&hk_translate, &hk_ocr, &hk_ocr_copy, &hk_replace]
            .into_iter()
            .enumerate()
        {
            subs.push(cx.subscribe_in(
                hk_entity,
                window,
                move |this, _, ev: &InputEvent, window, cx| {
                    if this.suppress_input_dirty {
                        return;
                    }
                    match ev {
                        InputEvent::Focus => {
                            this.focused_hotkey_slot = Some(slot);
                            this.rt.set_hotkeys_suspended(true);
                            cx.notify();
                        }
                        InputEvent::Change => {
                            this.hotkey_probe_cache.borrow_mut().clear();
                            this.schedule_debounced_save(cx);
                        }
                        InputEvent::Blur => {
                            if this.focused_hotkey_slot == Some(slot) {
                                this.focused_hotkey_slot = None;
                            }
                            this.hotkey_probe_cache.borrow_mut().clear();
                            this.commit_auto_save(Some(window), cx);
                            if this.focused_hotkey_slot.is_none() {
                                this.rt.set_hotkeys_suspended(false);
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => {
                            this.focused_hotkey_slot = None;
                            this.hotkey_probe_cache.borrow_mut().clear();
                            this.commit_auto_save(Some(window), cx);
                            this.rt.set_hotkeys_suspended(false);
                            cx.notify();
                        }
                    }
                },
            ));
        }
        subs.push(cx.observe_window_activation(window, |this, window, _cx| {
            if !window.is_window_active() {
                this.rt.set_hotkeys_suspended(false);
            } else if this.focused_hotkey_slot.is_some() {
                this.rt.set_hotkeys_suspended(true);
            }
        }));
        for txt_entity in [
            &blacklist_input,
            &api_profile_name,
            &api_base_url,
            &api_key,
            &api_model,
        ] {
            subs.push(cx.subscribe_in(
                txt_entity,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if this.suppress_input_dirty {
                        return;
                    }
                    match ev {
                        InputEvent::Change => {
                            this.schedule_debounced_save(cx);
                        }
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            this.commit_auto_save(Some(window), cx);
                        }
                        _ => {}
                    }
                },
            ));
        }

        // P2-3: 延迟并异步化 3 类模型扫描、系统 TTS 音色枚举与运行中进程枚举（遵循 §6.24，开窗零阻塞）
        let base_dir_bg = rt.base_dir.clone();
        let cfg_bg = cfg.clone();
        cx.spawn(async move |this, cx| {
            let (tm, vm, om, voices, apps) = cx
                .background_executor()
                .spawn(async move {
                    let mut text_models = gguf::scan_text_models(
                        &base_dir_bg,
                        &cfg_bg.custom_model_paths,
                        &cfg_bg.hidden_text_models,
                    );
                    gguf::sort_models(&mut text_models, &cfg_bg.model_sort_order);
                    let mut vision_models = gguf::scan_vision_models(
                        &base_dir_bg,
                        &cfg_bg.custom_vision_models,
                        &cfg_bg.hidden_vision_models,
                    );
                    gguf::sort_models(&mut vision_models, &cfg_bg.vision_model_sort_order);
                    let mut ocr_models = ocr_worker::scan_ocr_models(
                        &base_dir_bg,
                        &cfg_bg.custom_ocr_model_dirs,
                        &cfg_bg.hidden_ocr_models,
                    );
                    ocr_worker::sort_ocr_models(&mut ocr_models, &cfg_bg.ocr_model_sort_order);
                    let voices = speech::list_system_voices();
                    let apps = dnd::get_running_apps();
                    (text_models, vision_models, ocr_models, voices, apps)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.text_models = tm;
                view.vision_models = vm;
                view.ocr_models = om;
                view.voices = voices;
                view.set_running_apps(apps);
                view.tts_selects_dirty = true;
                cx.notify();
            });
        })
        .detach();

        let weak_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            let _ = weak_close.update(cx, |view, cx| {
                view.close_preview_popup(cx);
                view.focused_hotkey_slot = None;
                // 关闭设置页前立即刷盘尚未落盘的防抖输入改动，并恢复全局热键注册
                if view.save_state == AutoSaveState::Pending {
                    view.commit_auto_save(None, cx);
                }
                view.rt.set_hotkeys_suspended(false);
            });
            true
        });

        let update_ready_restart = updater::has_pending_update(&rt.base_dir);
        Self {
            rt,
            active_nav: 0,
            initial_snapshot: cfg.clone(),
            last_saved: cfg.clone(),
            draft: cfg,
            save_state: AutoSaveState::Idle,
            save_error: None,
            debounce_gen: 0,
            saved_badge_gen: 0,
            suppress_input_dirty: false,
            selects_dirty: false,
            tts_selects_dirty: false,
            status_hint: None,
            update_status: None,
            available_update: None,
            update_downloading: false,
            update_ready_restart,
            api_testing: false,
            api_test_status: None,
            tts_selected_lang: "zh".into(),
            text_models: Vec::new(),
            vision_models: Vec::new(),
            ocr_models: Vec::new(),
            gpu_probing: false,
            capsule_toast: None,
            capsule_toast_gen: 0,
            hotkey_probe_cache: RefCell::new(HashMap::new()),
            focused_hotkey_slot: None,
            voices: Vec::new(),
            voices_refreshing: false,
            tts_natural_fallback_notice: false,
            running_apps: Vec::new(),
            running_app_icons: HashMap::new(),
            running_apps_scroll: motion::SmoothScroll::new(),
            hk_translate,
            hk_ocr,
            hk_ocr_copy,
            hk_replace,
            blacklist_input,
            api_profile_name,
            api_base_url,
            api_key,
            api_model,
            ui_lang_select,
            target_lang_select,
            secondary_lang_select,
            grab_mode_select,
            history_max_select,
            idle_memory_trim_select,
            unload_policy_select,
            unload_seconds_select,
            unload_toast_sec_select,
            model_sort_select,
            ocr_model_sort_select,
            api_type_select,
            ocr_mode_select,
            ocr_idle_select,
            ocr_toast_sec_select,
            tts_lang_select,
            tts_voice_select,
            theme_select,
            popup_multi_mode_select,
            auto_close_sec_select,
            timed_close_sec_select,
            builtin_icon_previews,
            custom_icon_preview,
            opacity_slider,
            opacity_input,
            width_slider,
            width_input,
            tts_rate_slider,
            tts_rate_input,
            font_scale_slider,
            font_scale_input,
            src_max_h_slider,
            src_max_h_input,
            res_max_h_slider,
            res_max_h_input,
            scroll_handle: motion::SmoothScroll::new(),
            model_list_scroll: motion::SmoothScroll::new(),
            ocr_list_scroll: motion::SmoothScroll::new(),
            nav_anim_gen: 0,
            preview_popup: None,
            preview_view: None,
            _subs: subs,
        }
    }

    // ===== 下拉框同步辅助 =====

    fn sync_secondary_lang_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let opts = build_secondary_lang_options(&self.draft.target_language);
        let cur = self.draft.secondary_target_language.clone();
        self.suppress_input_dirty = true;
        self.secondary_lang_select.update(cx, |s, cx| {
            s.set_items(opts, window, cx);
            s.set_selected_value(&cur, window, cx);
        });
        self.suppress_input_dirty = false;
    }

    fn sync_engine_mode_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_vision = self.draft.is_vision_work_mode();
        let policy = if is_vision {
            self.draft.vision_unload_policy.clone()
        } else {
            self.draft.unload_policy.clone()
        };
        let secs = if is_vision {
            unload_seconds_key(self.draft.vision_unload_seconds)
        } else {
            unload_seconds_key(self.draft.unload_seconds)
        };
        let sort = if is_vision {
            normalize_model_sort(&self.draft.vision_model_sort_order)
        } else {
            normalize_model_sort(&self.draft.model_sort_order)
        };
        self.suppress_input_dirty = true;
        self.unload_policy_select
            .update(cx, |s, cx| s.set_selected_value(&policy, window, cx));
        self.unload_seconds_select
            .update(cx, |s, cx| s.set_selected_value(&secs, window, cx));
        self.model_sort_select
            .update(cx, |s, cx| s.set_selected_value(&sort, window, cx));
        self.suppress_input_dirty = false;
    }

    fn collect_tts_langs(&self) -> Vec<String> {
        let mut tts_langs: Vec<String> = Vec::new();
        for v in &self.voices {
            let prefix = v
                .language
                .split(['-', '_'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !prefix.is_empty() && !tts_langs.iter().any(|x| x == &prefix) {
                tts_langs.push(prefix);
            }
        }
        if tts_langs.is_empty() {
            tts_langs.push("zh".into());
            tts_langs.push("en".into());
        }
        tts_langs
    }

    pub(super) fn show_capsule_toast(
        &mut self,
        msg: impl Into<SharedString>,
        is_warn: bool,
        duration_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.capsule_toast_gen = self.capsule_toast_gen.wrapping_add(1);
        let my_gen = self.capsule_toast_gen;
        self.capsule_toast = Some((msg.into(), is_warn));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(duration_ms))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.capsule_toast_gen == my_gen {
                    view.capsule_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_voices(&mut self, cx: &mut Context<Self>) {
        if self.voices_refreshing {
            return;
        }
        self.voices_refreshing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let voices = cx
                .background_executor()
                .spawn(async { speech::list_system_voices() })
                .await;
            let count = voices.len();
            let _ = this.update(cx, |view, cx| {
                view.voices = voices;
                view.voices_refreshing = false;
                view.tts_selects_dirty = true;
                view.show_capsule_toast(
                    i18n::format("Str_MsgVoicesRefreshedFmt", &[&count.to_string()]),
                    false,
                    2600,
                    cx,
                );
            });
        })
        .detach();
    }

    pub(super) fn sync_tts_voice_select(
        &mut self,
        auto_select_natural: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lang = self.tts_selected_lang.clone();
        let lang_voices: Vec<&speech::VoiceEntry> = self
            .voices
            .iter()
            .filter(|v| {
                v.language
                    .split(['-', '_'])
                    .next()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(&lang)
            })
            .collect();

        let (display_voices, fell_back) = if self.draft.tts_natural_only {
            let natural: Vec<&speech::VoiceEntry> = lang_voices
                .iter()
                .copied()
                .filter(|v| speech::is_natural_voice(&v.display_name))
                .collect();
            if natural.is_empty() {
                (lang_voices, true)
            } else {
                (natural, false)
            }
        } else {
            (lang_voices, false)
        };
        self.tts_natural_fallback_notice = fell_back;

        let filtered: Vec<SettingOption> = display_voices
            .into_iter()
            .map(|v| {
                let short = speech::format_voice_short_label(&v.display_name);
                SettingOption::with_tooltip(short, v.display_name.clone(), v.display_name.clone())
            })
            .collect();

        let cur_voice = self.draft.get_tts_voice(&lang).to_string();
        let exact_match = filtered
            .iter()
            .find(|o| o.value.eq_ignore_ascii_case(&cur_voice));
        let target_val = exact_match
            .or_else(|| filtered.first())
            .map(|o| o.value.clone())
            .unwrap_or_default();

        if auto_select_natural
            && self.draft.tts_natural_only
            && !fell_back
            && exact_match.is_none()
            && !target_val.is_empty()
        {
            self.draft.set_tts_voice(&lang, &target_val);
        }

        self.suppress_input_dirty = true;
        self.tts_voice_select.update(cx, |s, cx| {
            s.set_items(filtered, window, cx);
            if !target_val.is_empty() {
                s.set_selected_value(&target_val, window, cx);
            }
        });
        self.suppress_input_dirty = false;
    }

    fn sync_tts_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let langs = self.collect_tts_langs();
        if !langs.iter().any(|l| l == &self.tts_selected_lang) {
            self.tts_selected_lang = langs[0].clone();
        }
        let lang_opts: Vec<SettingOption> = langs
            .iter()
            .map(|l| SettingOption::new(l.to_uppercase(), l.clone()))
            .collect();
        let active_lang = self.tts_selected_lang.clone();
        self.suppress_input_dirty = true;
        self.tts_lang_select.update(cx, |s, cx| {
            s.set_items(lang_opts, window, cx);
            s.set_selected_value(&active_lang, window, cx);
        });
        self.suppress_input_dirty = false;
        self.sync_tts_voice_select(false, window, cx);
    }

    fn sync_all_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.suppress_input_dirty = true;

        let ui_opts = build_ui_lang_options();
        let ui_val = self.draft.ui_language.clone();
        self.ui_lang_select.update(cx, |s, cx| {
            s.set_items(ui_opts, window, cx);
            s.set_selected_value(&ui_val, window, cx);
        });

        let tgt_opts = build_target_lang_options();
        let tgt_val = self.draft.target_language.clone();
        self.target_lang_select.update(cx, |s, cx| {
            s.set_items(tgt_opts, window, cx);
            s.set_selected_value(&tgt_val, window, cx);
        });

        let sec_opts = build_secondary_lang_options(&self.draft.target_language);
        let sec_val = self.draft.secondary_target_language.clone();
        self.secondary_lang_select.update(cx, |s, cx| {
            s.set_items(sec_opts, window, cx);
            s.set_selected_value(&sec_val, window, cx);
        });

        let grab = self.draft.grab_mode.clone();
        self.grab_mode_select
            .update(cx, |s, cx| s.set_selected_value(&grab, window, cx));

        let hist_max_opts = build_history_max_options();
        let hist_max_val = history_max_key(self.draft.history_max_items);
        self.history_max_select.update(cx, |s, cx| {
            s.set_items(hist_max_opts, window, cx);
            s.set_selected_value(&hist_max_val, window, cx);
        });

        let trim_opts = build_idle_trim_options();
        let trim_val = idle_trim_key(self.draft.idle_memory_trim_seconds);
        self.idle_memory_trim_select.update(cx, |s, cx| {
            s.set_items(trim_opts, window, cx);
            s.set_selected_value(&trim_val, window, cx);
        });

        let unload_opts = build_unload_seconds_options();
        self.unload_seconds_select.update(cx, |s, cx| {
            s.set_items(unload_opts, window, cx);
        });

        let ocr_sort = normalize_model_sort(&self.draft.ocr_model_sort_order);
        self.ocr_model_sort_select
            .update(cx, |s, cx| s.set_selected_value(&ocr_sort, window, cx));

        let unload_toast = toast_seconds_key(self.draft.model_unload_toast_seconds);
        self.unload_toast_sec_select
            .update(cx, |s, cx| s.set_selected_value(&unload_toast, window, cx));

        let api_type = normalize_api_type(&self.draft.api_type);
        self.api_type_select
            .update(cx, |s, cx| s.set_selected_value(&api_type, window, cx));

        let ocr_mode = self.draft.ocr_engine_mode.clone();
        self.ocr_mode_select
            .update(cx, |s, cx| s.set_selected_value(&ocr_mode, window, cx));

        let ocr_idle = ocr_idle_key(self.draft.ocr_idle_unload_seconds);
        self.ocr_idle_select
            .update(cx, |s, cx| s.set_selected_value(&ocr_idle, window, cx));

        let ocr_toast = toast_seconds_key(self.draft.ocr_copy_toast_seconds);
        self.ocr_toast_sec_select
            .update(cx, |s, cx| s.set_selected_value(&ocr_toast, window, cx));

        let theme_opts = build_theme_options();
        let theme_val = self.draft.theme.clone();
        self.theme_select.update(cx, |s, cx| {
            s.set_items(theme_opts, window, cx);
            s.set_selected_value(&theme_val, window, cx);
        });

        let multi_opts = build_popup_multi_mode_options();
        let multi_val = self.draft.popup_multi_mode.clone();
        self.popup_multi_mode_select.update(cx, |s, cx| {
            s.set_items(multi_opts, window, cx);
            s.set_selected_value(&multi_val, window, cx);
        });

        let auto_close = auto_close_sec_key(self.draft.popup_auto_close_seconds);
        self.auto_close_sec_select
            .update(cx, |s, cx| s.set_selected_value(&auto_close, window, cx));

        let timed_close = timed_close_sec_key(self.draft.popup_timed_close_seconds);
        self.timed_close_sec_select
            .update(cx, |s, cx| s.set_selected_value(&timed_close, window, cx));

        self.suppress_input_dirty = false;
        self.sync_engine_mode_selects(window, cx);
        self.sync_tts_selects(window, cx);
    }

    fn pull_inputs_into_draft(&mut self, cx: &App) {
        self.draft.hotkey = self.hk_translate.read(cx).value().trim().to_string();
        self.draft.ocr_hotkey = self.hk_ocr.read(cx).value().trim().to_string();
        self.draft.ocr_copy_hotkey = self.hk_ocr_copy.read(cx).value().trim().to_string();
        self.draft.replace_hotkey = self.hk_replace.read(cx).value().trim().to_string();
        self.draft.dnd_blacklist_processes = self
            .blacklist_input
            .read(cx)
            .value()
            .split([',', '，', ';', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.draft.api_base_url = self.api_base_url.read(cx).value().trim().to_string();
        self.draft.api_key = self.api_key.read(cx).value().trim().to_string();
        self.draft.api_model = self.api_model.read(cx).value().trim().to_string();
        let edited_prof_name = self.api_profile_name.read(cx).value().trim().to_string();
        if !self.draft.active_profile.is_empty()
            && edited_prof_name == self.draft.active_profile
            && let Some(active) = self
                .draft
                .api_profiles
                .iter_mut()
                .find(|p| p.name == self.draft.active_profile)
        {
            active.api_type = self.draft.api_type.clone();
            active.base_url = self.draft.api_base_url.clone();
            active.api_key = self.draft.api_key.clone();
            active.model = self.draft.api_model.clone();
        }

        // 兜底提交所有滑块数值输入框中未失焦的编辑
        if let Some(v) = parse_numeric_text(self.opacity_input.read(cx).value().as_ref()) {
            let min_pct = (POPUP_OPACITY_MIN * 100.0).round() as f32;
            let max_pct = (POPUP_OPACITY_MAX * 100.0).round() as f32;
            self.draft.popup_opacity = (v.round().clamp(min_pct, max_pct) as f64 / 100.0)
                .clamp(POPUP_OPACITY_MIN, POPUP_OPACITY_MAX);
        }
        if let Some(v) = parse_numeric_text(self.width_input.read(cx).value().as_ref()) {
            self.draft.popup_width = v.round().clamp(460.0, 840.0) as f64;
        }
        if let Some(v) = parse_numeric_text(self.tts_rate_input.read(cx).value().as_ref()) {
            self.draft.tts_rate_percent = v.round().clamp(-50.0, 100.0) as i32;
        }
        if let Some(v) = parse_numeric_text(self.font_scale_input.read(cx).value().as_ref()) {
            self.draft.ui_font_scale = (v.round().clamp(85.0, 135.0) / 100.0) as f64;
        }
        if let Some(v) = parse_numeric_text(self.src_max_h_input.read(cx).value().as_ref()) {
            self.draft.popup_source_max_height = v.round().clamp(80.0, 360.0) as f64;
        }
        if let Some(v) = parse_numeric_text(self.res_max_h_input.read(cx).value().as_ref()) {
            self.draft.popup_result_max_height = v.round().clamp(180.0, 640.0) as f64;
        }
    }

    fn sync_api_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.draft.active_profile.clone();
        let url = self.draft.api_base_url.clone();
        let key = self.draft.api_key.clone();
        let model = self.draft.api_model.clone();
        let api_type = normalize_api_type(&self.draft.api_type);
        self.suppress_input_dirty = true;
        self.api_profile_name
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.api_base_url
            .update(cx, |s, cx| s.set_value(url, window, cx));
        self.api_key
            .update(cx, |s, cx| s.set_value(key, window, cx));
        self.api_model
            .update(cx, |s, cx| s.set_value(model, window, cx));
        self.api_type_select
            .update(cx, |s, cx| s.set_selected_value(&api_type, window, cx));
        self.suppress_input_dirty = false;
    }

    fn rescan_models_keep_hidden(&mut self) {
        self.text_models = gguf::scan_text_models(
            &self.rt.base_dir,
            &self.draft.custom_model_paths,
            &self.draft.hidden_text_models,
        );
        gguf::sort_models(&mut self.text_models, &self.draft.model_sort_order);
        self.vision_models = gguf::scan_vision_models(
            &self.rt.base_dir,
            &self.draft.custom_vision_models,
            &self.draft.hidden_vision_models,
        );
        gguf::sort_models(&mut self.vision_models, &self.draft.vision_model_sort_order);
        self.ocr_models = ocr_worker::scan_ocr_models(
            &self.rt.base_dir,
            &self.draft.custom_ocr_model_dirs,
            &self.draft.hidden_ocr_models,
        );
        ocr_worker::sort_ocr_models(&mut self.ocr_models, &self.draft.ocr_model_sort_order);
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        self.draft.hidden_text_models.clear();
        self.draft.hidden_vision_models.clear();
        self.draft.hidden_ocr_models.clear();
        self.rt.invalidate_model_scan_cache();
        self.rescan_models_keep_hidden();
        self.status_hint = Some(SharedString::from(format!(
            "已刷新：文本 {} 款 · 视觉 {} 款 · OCR {} 套",
            self.text_models.len(),
            self.vision_models.len(),
            self.ocr_models.len()
        )));
        self.commit_auto_save(None, cx);
        cx.notify();
    }

    fn apply_visual_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let style = AppRuntime::style_from_config(&self.draft);
        *cx.global_mut::<AppStyleState>() = style.clone();
        AppStyleState::apply_to_gpui_theme(style.preset, style.dark, cx);
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }
        self.sync_preview_popup(cx);
    }

    pub(super) fn schedule_debounced_save(&mut self, cx: &mut Context<Self>) {
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let my_gen = self.debounce_gen;
        self.save_state = AutoSaveState::Pending;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.debounce_gen == my_gen {
                    view.commit_auto_save(None, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn commit_auto_save(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        self.pull_inputs_into_draft(cx);
        let hotkey_slots = [
            (self.draft.hotkey.as_str(), false),
            (self.draft.ocr_hotkey.as_str(), false),
            (self.draft.ocr_copy_hotkey.as_str(), true),
            (self.draft.replace_hotkey.as_str(), false),
        ];
        let hotkeys_valid = crate::platform::hotkey::validate_hotkey_slots(&hotkey_slots).is_ok();
        let mut candidate = self.draft.clone();
        if !hotkeys_valid {
            // 热键尚处于无效/裸键/两步互换暂态重复状态时，不覆盖上次有效热键，也不下发坏热键重载
            candidate.hotkey = self.last_saved.hotkey.clone();
            candidate.ocr_hotkey = self.last_saved.ocr_hotkey.clone();
            candidate.ocr_copy_hotkey = self.last_saved.ocr_copy_hotkey.clone();
            candidate.replace_hotkey = self.last_saved.replace_hotkey.clone();
        }
        candidate.normalize();
        if candidate == self.last_saved {
            if self.save_state == AutoSaveState::Pending {
                self.save_state = AutoSaveState::Idle;
                cx.notify();
            }
            return;
        }

        let prev = self.last_saved.clone();
        let saved = match self.rt.save_full_config(candidate) {
            Ok(s) => s,
            Err(err) => {
                self.mark_save_failed(err, cx);
                return;
            }
        };
        self.save_error = None;
        self.last_saved = saved.clone();
        self.draft = saved;
        self.hotkey_probe_cache.borrow_mut().clear();

        let visual_changed = prev.theme != self.draft.theme
            || prev.ui_skin != self.draft.ui_skin
            || (prev.popup_opacity - self.draft.popup_opacity).abs() > 1e-4
            || (prev.ui_font_scale - self.draft.ui_font_scale).abs() > 1e-4;
        if visual_changed {
            let style = AppRuntime::style_from_config(&self.draft);
            *cx.global_mut::<AppStyleState>() = style.clone();
            AppStyleState::apply_to_gpui_theme(style.preset, style.dark, cx);
            if let Some(w) = window
                && let Some(hwnd) = win_bridge::extract_hwnd(w)
            {
                win_bridge::apply_win11_dwm(hwnd, style.dark);
            }
            cx.refresh_windows();
        }
        self.sync_preview_popup(cx);

        self.save_state = AutoSaveState::JustSaved;
        self.saved_badge_gen = self.saved_badge_gen.wrapping_add(1);
        let my_badge_gen = self.saved_badge_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.saved_badge_gen == my_badge_gen
                    && view.save_state == AutoSaveState::JustSaved
                {
                    view.save_state = AutoSaveState::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn mark_external_saved(&mut self, cx: &mut Context<Self>) {
        self.save_error = None;
        self.last_saved = self.draft.clone();
        self.save_state = AutoSaveState::JustSaved;
        self.saved_badge_gen = self.saved_badge_gen.wrapping_add(1);
        let my_badge_gen = self.saved_badge_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.saved_badge_gen == my_badge_gen
                    && view.save_state == AutoSaveState::JustSaved
                {
                    view.save_state = AutoSaveState::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn mark_save_failed(
        &mut self,
        err: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.save_error = Some(err.into());
        self.save_state = AutoSaveState::Failed;
        self.saved_badge_gen = self.saved_badge_gen.wrapping_add(1);
        cx.notify();
    }

    fn changed_fields_count(&self) -> usize {
        let cur = if matches!(
            self.save_state,
            AutoSaveState::Pending | AutoSaveState::Failed
        ) {
            &self.draft
        } else {
            &self.last_saved
        };
        let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (
            serde_json::to_value(&self.initial_snapshot),
            serde_json::to_value(cur),
        ) else {
            return usize::from(cur != &self.initial_snapshot);
        };
        let mut diff = 0usize;
        for (k, va) in &a {
            if b.get(k) != Some(va) {
                diff += 1;
            }
        }
        diff
    }

    fn has_session_changes(&self) -> bool {
        self.last_saved != self.initial_snapshot || self.draft != self.initial_snapshot
    }

    fn undo_session_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let snap = self.initial_snapshot.clone();
        let restored = match self.rt.save_full_config(snap.clone()) {
            Ok(r) => r,
            Err(err) => {
                self.mark_save_failed(err, cx);
                return;
            }
        };
        self.save_error = None;
        self.last_saved = restored.clone();
        self.draft = restored.clone();

        self.suppress_input_dirty = true;
        self.hk_translate
            .update(cx, |s, cx| s.set_value(restored.hotkey.clone(), window, cx));
        self.hk_ocr
            .update(cx, |s, cx| s.set_value(restored.ocr_hotkey.clone(), window, cx));
        self.hk_ocr_copy.update(cx, |s, cx| {
            s.set_value(restored.ocr_copy_hotkey.clone(), window, cx);
        });
        self.hk_replace.update(cx, |s, cx| {
            s.set_value(restored.replace_hotkey.clone(), window, cx);
        });
        self.blacklist_input.update(cx, |s, cx| {
            s.set_value(restored.dnd_blacklist_processes.join(", "), window, cx);
        });
        self.api_profile_name.update(cx, |s, cx| {
            s.set_value(restored.active_profile.clone(), window, cx);
        });
        self.api_base_url
            .update(cx, |s, cx| s.set_value(restored.api_base_url.clone(), window, cx));
        self.api_key
            .update(cx, |s, cx| s.set_value(restored.api_key.clone(), window, cx));
        self.api_model
            .update(cx, |s, cx| s.set_value(restored.api_model.clone(), window, cx));

        let op_pct = (restored.popup_opacity * 100.0).round() as f32;
        sync_slider_input(&self.opacity_slider, &self.opacity_input, op_pct, window, cx);

        let w = restored.popup_width.clamp(460.0, 840.0) as f32;
        sync_slider_input(&self.width_slider, &self.width_input, w, window, cx);

        let rate = restored.tts_rate_percent.clamp(-50, 100) as f32;
        sync_slider_input(&self.tts_rate_slider, &self.tts_rate_input, rate, window, cx);

        let font_pct = (restored.ui_font_scale * 100.0).round().clamp(85.0, 135.0) as f32;
        sync_slider_input(
            &self.font_scale_slider,
            &self.font_scale_input,
            font_pct,
            window,
            cx,
        );

        let src_h = restored.popup_source_max_height.clamp(80.0, 360.0) as f32;
        sync_slider_input(&self.src_max_h_slider, &self.src_max_h_input, src_h, window, cx);

        let res_h = restored.popup_result_max_height.clamp(180.0, 640.0) as f32;
        sync_slider_input(&self.res_max_h_slider, &self.res_max_h_input, res_h, window, cx);
        self.suppress_input_dirty = false;

        i18n::apply(&self.draft.ui_language);
        self.sync_all_selects(window, cx);
        self.rescan_models_keep_hidden();
        self.hotkey_probe_cache.borrow_mut().clear();
        self.apply_visual_preview(window, cx);
        win_bridge::set_active_app_icon(
            self.draft.tray_icon_style,
            &self.draft.custom_tray_icon_path,
        );
        cx.refresh_windows();

        self.status_hint = None;
        self.save_state = AutoSaveState::Undone;
        self.saved_badge_gen = self.saved_badge_gen.wrapping_add(1);
        let my_badge_gen = self.saved_badge_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.saved_badge_gen == my_badge_gen && view.save_state == AutoSaveState::Undone
                {
                    view.save_state = AutoSaveState::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.rt.set_hotkeys_suspended(false);
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_id = cx.entity_id();
        self.scroll_handle.advance(view_id, window);
        self.model_list_scroll.advance(view_id, window);
        self.ocr_list_scroll.advance(view_id, window);
        self.running_apps_scroll.advance(view_id, window);
        let style = cx.global::<AppStyleState>().clone();
        style.apply_window_font_scale(window);
        let pal = style.palette();
        if let Some(hwnd) = win_bridge::extract_hwnd(window) {
            win_bridge::apply_win11_dwm(hwnd, style.dark);
        }

        if self.selects_dirty {
            self.selects_dirty = false;
            self.sync_all_selects(window, cx);
        } else if self.tts_selects_dirty {
            self.tts_selects_dirty = false;
            self.sync_tts_selects(window, cx);
        }

        let page_content = match self.active_nav {
            0 => self.render_page_general(&pal, cx),
            1 => self.render_page_engine(&pal, cx),
            2 => self.render_page_api(&pal, cx),
            3 => self.render_page_ocr_tts(&pal, cx),
            4 => self.render_page_appearance(&pal, cx),
            _ => self.render_page_about(&pal, cx),
        };

        div()
            .size_full()
            .flex()
            .bg(pal.window_bg)
            .text_color(pal.text_primary)
            .font_family(pal.font_family)
            // 左侧导航栏
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(206.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p_3()
                    .bg(pal.sidebar_bg)
                    .border_r_1()
                    .border_color(pal.divider)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .px_2p5()
                                    .py_2()
                                    .mb_2()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::BOLD)
                                            .child("QuickTrans"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(format!("v{}", updater::CURRENT_VERSION)),
                                    ),
                            )
                            .children(NAV_TAB_KEYS.iter().enumerate().map(|(idx, &key)| {
                                let active = idx == self.active_nav;
                                let hover_bg = pal.accent_soft;
                                let hover_fg = pal.accent;
                                div()
                                    .id(("set-nav", idx))
                                    .cursor_pointer()
                                    .px_3()
                                    .py_2()
                                    .rounded(pal.pill_radius)
                                    .text_sm()
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .bg(if active {
                                        pal.accent_soft
                                    } else {
                                        rgba(0x00000000).into()
                                    })
                                    .text_color(if active {
                                        pal.accent
                                    } else {
                                        pal.text_secondary
                                    })
                                    .when(!active, move |el| {
                                        el.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                                    })
                                    .child(i18n::t(key))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.active_nav != idx {
                                            this.active_nav = idx;
                                            this.nav_anim_gen =
                                                this.nav_anim_gen.wrapping_add(1);
                                            this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                                        }
                                        cx.notify();
                                    }))
                            })),
                    )
                    // 左下角快捷入口（仅保留模型下载与管理）
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .pt_2()
                            .border_t_1()
                            .border_color(pal.divider)
                            .child(
                                toolbar_outline_btn(
                                    "sb-comp",
                                    i18n::t("Str_CompTitle"),
                                    cx.listener(|this, _, _, _| {
                                        let _ = this
                                            .rt
                                            .native_tx
                                            .try_send(NativeEvent::OpenComponents(None));
                                    }),
                                )
                                .w_full(),
                            ),
                    ),
            )
            // 右侧主内容 + 底部保存条
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // 滚动区
                    .child({
                        let nav_gen = self.nav_anim_gen;
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_hidden()
                            .vertical_scrollbar(self.scroll_handle.handle())
                            .child(
                                div()
                                    .id("settings-main-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(self.scroll_handle.handle())
                                    .child(
                                        div()
                                            .w_full()
                                            .min_h_full()
                                            .min_w_0()
                                            .p_5()
                                            .flex()
                                            .flex_col()
                                            .gap(pal.row_gap)
                                            .on_scroll(self.scroll_handle.wheel_listener(view_id))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xl()
                                                    .font_weight(FontWeight::BOLD)
                                                    .child(i18n::t(NAV_TAB_KEYS[self.active_nav])),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .w_full()
                                                    .min_w_0()
                                                    .child(page_content)
                                                    .with_animation(
                                                        ("settings-page-anim", nav_gen),
                                                        motion::tab_enter_animation(),
                                                        |el, delta| {
                                                            motion::apply_fade_slide(el, delta, 6.0)
                                                        },
                                                    ),
                                            ),
                                    ),
                            )
                            .when_some(self.capsule_toast.clone(), |el, (msg, is_warn)| {
                                el.child(
                                    div()
                                        .absolute()
                                        .bottom_4()
                                        .left_0()
                                        .right_0()
                                        .flex()
                                        .justify_center()
                                        .px_6()
                                        .child(
                                            div()
                                                .max_w(px(560.0))
                                                .px_3p5()
                                                .py_2()
                                                .rounded_full()
                                                .bg(if is_warn {
                                                    rgb(0x9F1239).into()
                                                } else {
                                                    pal.card_elevated_bg
                                                })
                                                .border_1()
                                                .border_color(if is_warn {
                                                    rgb(0xE11D48).into()
                                                } else {
                                                    pal.accent
                                                })
                                                .shadow_md()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .w(px(7.0))
                                                        .h(px(7.0))
                                                        .rounded_full()
                                                        .bg(if is_warn {
                                                            rgb(0xFDA4AF).into()
                                                        } else {
                                                            pal.accent
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if is_warn {
                                                            rgb(0xFFFFFF).into()
                                                        } else {
                                                            pal.text_primary
                                                        })
                                                        .child(msg),
                                                ),
                                        ),
                                )
                            })
                    })
                    // 底部自动保存状态胶囊 + 撤销本次修改
                    .child({
                        let has_changes = self.has_session_changes();
                        let changed_n = self.changed_fields_count();
                        let (cap_bg, cap_border, dot_color, cap_fg, cap_icon, cap_text): (
                            Hsla,
                            Hsla,
                            Hsla,
                            Hsla,
                            Option<&'static str>,
                            String,
                        ) = match self.save_state {
                            AutoSaveState::JustSaved => (
                                pal.success.opacity(0.12),
                                pal.success.opacity(0.42),
                                pal.success,
                                pal.success,
                                Some("✓"),
                                i18n::t("Str_AutoSaveJustSaved"),
                            ),
                            AutoSaveState::Pending => {
                                let amber: Hsla = if style.dark {
                                    rgb(0xFBBF24).into()
                                } else {
                                    rgb(0xD97706).into()
                                };
                                (
                                    amber.opacity(0.14),
                                    amber.opacity(0.45),
                                    amber,
                                    amber,
                                    None,
                                    i18n::t("Str_AutoSaveSaving"),
                                )
                            }
                            AutoSaveState::Undone => (
                                pal.accent_soft,
                                pal.accent.opacity(0.42),
                                pal.accent,
                                pal.accent,
                                Some("↺"),
                                i18n::t("Str_AutoSaveUndone"),
                            ),
                            AutoSaveState::Failed => {
                                let danger: Hsla = if style.dark {
                                    rgb(0xFB7185).into()
                                } else {
                                    rgb(0xE11D48).into()
                                };
                                let reason = self.save_error.as_deref().unwrap_or("I/O error");
                                (
                                    danger.opacity(0.14),
                                    danger.opacity(0.48),
                                    danger,
                                    danger,
                                    Some("!"),
                                    i18n::format("Str_AutoSaveFailedFmt", &[reason]),
                                )
                            }
                            AutoSaveState::Idle => {
                                let label = if changed_n > 0 {
                                    i18n::format(
                                        "Str_AutoSaveIdleChangedFmt",
                                        &[&changed_n.to_string()],
                                    )
                                } else {
                                    i18n::t("Str_AutoSaveIdle")
                                };
                                (
                                    pal.pill_bg.opacity(0.75),
                                    pal.divider,
                                    pal.text_muted.opacity(0.75),
                                    pal.text_secondary,
                                    None,
                                    label,
                                )
                            }
                        };

                        let undo_btn = if has_changes {
                            toolbar_primary_btn(
                                "set-undo",
                                i18n::t("Str_BtnUndoSession"),
                                cx.listener(|this, _, window, cx| {
                                    this.undo_session_changes(window, cx);
                                }),
                            )
                        } else {
                            toolbar_outline_btn(
                                "set-undo",
                                i18n::t("Str_BtnUndoSession"),
                                cx.listener(|this, _, window, cx| {
                                    this.undo_session_changes(window, cx);
                                }),
                            )
                            .disabled(true)
                        };

                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .px_5()
                            .py_2p5()
                            .bg(pal.sidebar_bg)
                            .border_t_1()
                            .border_color(pal.divider)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px_2p5()
                                            .py_1()
                                            .rounded_full()
                                            .bg(cap_bg)
                                            .border_1()
                                            .border_color(cap_border)
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(if let Some(icon) = cap_icon {
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xs()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(dot_color)
                                                    .child(icon)
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .flex_shrink_0()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(dot_color)
                                                    .into_any_element()
                                            })
                                            .child(
                                                div()
                                                    .max_w(px(520.0))
                                                    .truncate()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(cap_fg)
                                                    .child(cap_text),
                                            ),
                                    )
                                    .when_some(self.status_hint.clone(), |el, hint| {
                                        el.child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .text_color(pal.text_muted)
                                                .child(hint),
                                        )
                                    }),
                            )
                            .child(div().flex_shrink_0().child(undo_btn))
                    }),
            )
    }
}
