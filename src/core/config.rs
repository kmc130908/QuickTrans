use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use jiff::Zoned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::core::logger;

pub const POPUP_OPACITY_MIN: f64 = 0.55;
pub const POPUP_OPACITY_MAX: f64 = 1.0;
const DPAPI_PREFIX: &str = "dpapi:";

/// 一套在线接口配置。ApiKey 对百度是「appid:密钥」，对有道是「appKey:appSecret」。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ApiProfile {
    pub name: String,
    #[serde(rename = "Type")]
    pub api_type: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl Default for ApiProfile {
    fn default() -> Self {
        Self {
            name: "新接口".into(),
            api_type: "openai".into(),
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
        }
    }
}

/// 一套视觉大模型配对（主模型 .gguf + 多模态投影 mmproj*.gguf）
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct VisionModelEntry {
    pub model_path: String,
    pub mmproj_path: String,
    pub display_name: String,
}

/// QuickTrans 全局配置：100% 兼容现版 C# v2.6.2 的 config.json（PascalCase 字段名与全部默认值）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AppConfig {
    // ---------- 触发 ----------
    pub hotkey: String,
    pub ocr_hotkey: String,
    pub ocr_copy_hotkey: String,
    pub ocr_copy_toast_enabled: bool,
    pub ocr_copy_toast_seconds: f64,
    pub ocr_copy_join_lines: bool,
    pub ocr_copy_history_enabled: bool,
    pub model_unload_toast_enabled: bool,
    pub model_unload_toast_seconds: f64,
    pub replace_hotkey: String,
    pub double_ctrl_c_enabled: bool,

    // ---------- 文本 ----------
    pub smart_join_lines: bool,
    pub word_dict_enabled: bool,
    pub grab_mode: String,

    // ---------- 主题、皮肤与语言 ----------
    pub theme: String,
    /// GPUI 专属 3 套皮肤风格：fluent / shadcn / capsule（向下兼容旧 config.json）
    pub ui_skin: String,
    pub tray_icon_style: i32,
    pub custom_tray_icon_path: String,
    pub ui_font_scale: f64,
    pub ui_language: String,

    // ---------- 历史与免打扰 ----------
    pub history_enabled: bool,
    pub history_max_items: i32,
    pub dnd_fullscreen_game: bool,
    pub dnd_fullscreen_video: bool,
    pub dnd_blacklist_enabled: bool,
    pub dnd_blacklist_processes: Vec<String>,
    pub dnd_fullscreen_whitelist: Vec<String>,

    // ---------- 引擎与模型 ----------
    pub engine: String,
    pub local_work_mode: String,
    pub selected_model: String,
    pub selected_vision_model: String,
    pub custom_model_paths: Vec<String>,
    pub custom_vision_models: Vec<VisionModelEntry>,
    pub hidden_text_models: Vec<String>,
    pub hidden_vision_models: Vec<String>,
    pub hidden_ocr_models: Vec<String>,
    pub model_sort_order: String,
    pub vision_model_sort_order: String,
    pub ocr_model_sort_order: String,
    pub gpu_layers: i32,
    pub use_gpu: bool,
    pub context_size: i32,
    pub engine_variant: String,
    pub unload_policy: String,
    pub unload_minutes: f64,
    pub unload_seconds: i32,
    pub vision_unload_policy: String,
    pub vision_unload_minutes: f64,
    pub vision_unload_seconds: i32,
    pub prewarm_model: bool,

    // ---------- OCR ----------
    pub ocr_engine_mode: String,
    pub selected_ocr_model: String,
    pub custom_ocr_model_dirs: Vec<String>,
    pub ocr_use_cls: bool,
    pub ocr_idle_unload_seconds: i32,

    // ---------- 下载与组件 ----------
    pub download_source: String,
    pub comp_sort_text: String,
    pub comp_sort_ocr: String,
    pub comp_sort_vision: String,

    // ---------- 在线接口与翻译语言 ----------
    pub api_type: String,
    pub api_base_url: String,
    pub api_profiles: Vec<ApiProfile>,
    pub active_profile: String,
    pub api_key: String,
    pub api_model: String,
    pub target_language: String,
    pub secondary_target_language: String,
    pub auto_direction: bool,
    pub quick_languages: Vec<String>,

    // ---------- 浮窗 ----------
    pub popup_width: f64,
    pub popup_source_max_height: f64,
    pub popup_result_max_height: f64,
    pub popup_auto_close: bool,
    pub popup_auto_close_seconds: i32,
    pub popup_auto_close_pause_on_hover: bool,
    pub popup_timed_close_enabled: bool,
    pub popup_timed_close_seconds: i32,
    pub popup_opacity: f64,
    pub popup_isolate_process: bool,
    pub popup_multi_mode: String,
    pub popup_hide_source: bool,
    pub popup_show_mode_tabs: bool,

    // ---------- 启动与引导 ----------
    pub component_hint_shown: bool,
    pub show_settings_on_startup: bool,
    pub welcome_shown: bool,
    pub auto_start: bool,
    pub idle_memory_trim_enabled: bool,
    pub idle_memory_trim_seconds: i32,

    // ---------- 朗读 ----------
    pub tts_enabled: bool,
    pub tts_natural_only: bool,
    pub tts_voice_zh: String,
    pub tts_voice_en: String,
    pub tts_voices_by_lang: BTreeMap<String, String>,
    pub tts_rate_percent: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hotkey: "Ctrl+Q".into(),
            ocr_hotkey: "Alt+S".into(),
            ocr_copy_hotkey: "Alt+C".into(),
            ocr_copy_toast_enabled: true,
            ocr_copy_toast_seconds: 1.5,
            ocr_copy_join_lines: false,
            ocr_copy_history_enabled: true,
            model_unload_toast_enabled: true,
            model_unload_toast_seconds: 1.5,
            replace_hotkey: "Alt+T".into(),
            double_ctrl_c_enabled: false,
            smart_join_lines: true,
            word_dict_enabled: true,
            grab_mode: "auto".into(),
            theme: "system".into(),
            ui_skin: "fluent".into(),
            tray_icon_style: 1,
            custom_tray_icon_path: String::new(),
            ui_font_scale: 1.0,
            ui_language: "auto".into(),
            history_enabled: true,
            history_max_items: 100,
            dnd_fullscreen_game: false,
            dnd_fullscreen_video: false,
            dnd_blacklist_enabled: true,
            dnd_blacklist_processes: Vec::new(),
            dnd_fullscreen_whitelist: Vec::new(),
            engine: "local".into(),
            local_work_mode: "text_ocr".into(),
            selected_model: String::new(),
            selected_vision_model: String::new(),
            custom_model_paths: Vec::new(),
            custom_vision_models: Vec::new(),
            hidden_text_models: Vec::new(),
            hidden_vision_models: Vec::new(),
            hidden_ocr_models: Vec::new(),
            model_sort_order: "size_desc".into(),
            vision_model_sort_order: "size_desc".into(),
            ocr_model_sort_order: "size_desc".into(),
            gpu_layers: 999,
            use_gpu: true,
            context_size: 4096,
            engine_variant: "gpu".into(),
            unload_policy: "never".into(),
            unload_minutes: 5.0,
            unload_seconds: 300,
            vision_unload_policy: "never".into(),
            vision_unload_minutes: 5.0,
            vision_unload_seconds: 300,
            prewarm_model: false,
            ocr_engine_mode: "system".into(),
            selected_ocr_model: String::new(),
            custom_ocr_model_dirs: Vec::new(),
            ocr_use_cls: true,
            ocr_idle_unload_seconds: 30,
            download_source: "cn".into(),
            comp_sort_text: "recommended".into(),
            comp_sort_ocr: "recommended".into(),
            comp_sort_vision: "recommended".into(),
            api_type: "openai".into(),
            api_base_url: String::new(),
            api_profiles: Vec::new(),
            active_profile: String::new(),
            api_key: String::new(),
            api_model: String::new(),
            target_language: "简体中文".into(),
            secondary_target_language: "英语".into(),
            auto_direction: true,
            quick_languages: vec![
                "简体中文".into(),
                "英语".into(),
                "日语".into(),
                "韩语".into(),
            ],
            popup_width: 580.0,
            popup_source_max_height: 96.0,
            popup_result_max_height: 400.0,
            popup_auto_close: true,
            popup_auto_close_seconds: 5,
            popup_auto_close_pause_on_hover: true,
            popup_timed_close_enabled: false,
            popup_timed_close_seconds: 30,
            popup_opacity: 1.0,
            popup_isolate_process: true,
            popup_multi_mode: "pin_to_multi".into(),
            popup_hide_source: false,
            popup_show_mode_tabs: false,
            component_hint_shown: false,
            show_settings_on_startup: true,
            welcome_shown: false,
            auto_start: false,
            idle_memory_trim_enabled: true,
            idle_memory_trim_seconds: 60,
            tts_enabled: true,
            tts_natural_only: false,
            tts_voice_zh: "Microsoft Huihui".into(),
            tts_voice_en: "Microsoft Zira".into(),
            tts_voices_by_lang: BTreeMap::new(),
            tts_rate_percent: 0,
        }
    }
}

impl AppConfig {
    pub fn is_vision_work_mode(&self) -> bool {
        self.local_work_mode.eq_ignore_ascii_case("vision")
    }

    pub fn active_local_model_name(&self) -> &str {
        if self.is_vision_work_mode() {
            &self.selected_vision_model
        } else {
            &self.selected_model
        }
    }

    pub fn active_unload_policy(&self) -> &str {
        if self.is_vision_work_mode() {
            &self.vision_unload_policy
        } else {
            &self.unload_policy
        }
    }

    pub fn active_unload_seconds(&self) -> i32 {
        if self.is_vision_work_mode() {
            self.vision_unload_seconds
        } else {
            self.unload_seconds
        }
    }

    pub fn get_tts_voice(&self, lang_code: &str) -> &str {
        let norm = normalize_tts_lang_key(lang_code);
        if !norm.is_empty()
            && let Some(mapped) = self.tts_voices_by_lang.get(&norm)
            && !mapped.trim().is_empty()
        {
            return mapped.as_str();
        }
        match norm.as_str() {
            "zh" => &self.tts_voice_zh,
            "en" => &self.tts_voice_en,
            _ => "",
        }
    }

    pub fn set_tts_voice(&mut self, lang_code: &str, voice_name: &str) {
        let norm = normalize_tts_lang_key(lang_code);
        if norm.is_empty() {
            return;
        }
        let clean = voice_name.trim().to_string();
        if clean.is_empty() {
            self.tts_voices_by_lang.remove(&norm);
        } else {
            self.tts_voices_by_lang.insert(norm.clone(), clean.clone());
        }
        if norm == "zh" {
            self.tts_voice_zh = clean;
        } else if norm == "en" {
            self.tts_voice_en = clean;
        }
    }

    pub fn sync_tts_voices(&mut self) {
        // 统一键为小写
        let mut normalized = BTreeMap::new();
        for (k, v) in std::mem::take(&mut self.tts_voices_by_lang) {
            let nk = normalize_tts_lang_key(&k);
            if !nk.is_empty() && !v.trim().is_empty() {
                normalized.insert(nk, v);
            }
        }
        if !normalized.contains_key("zh") && !self.tts_voice_zh.trim().is_empty() {
            normalized.insert("zh".into(), self.tts_voice_zh.clone());
        }
        if !normalized.contains_key("en") && !self.tts_voice_en.trim().is_empty() {
            normalized.insert("en".into(), self.tts_voice_en.clone());
        }
        if let Some(zh) = normalized.get("zh") {
            self.tts_voice_zh = zh.clone();
        }
        if let Some(en) = normalized.get("en") {
            self.tts_voice_en = en.clone();
        }
        self.tts_voices_by_lang = normalized;
    }

    pub fn sync_active_profile_to_top_level(&mut self) {
        if self.active_profile.trim().is_empty() || self.api_profiles.is_empty() {
            return;
        }
        if let Some(active) = self
            .api_profiles
            .iter()
            .find(|p| p.name == self.active_profile)
        {
            self.api_type = if active.api_type.trim().is_empty() {
                "openai".into()
            } else {
                active.api_type.clone()
            };
            self.api_base_url = active.base_url.clone();
            self.api_key = active.api_key.clone();
            self.api_model = active.model.clone();
        }
    }

    pub fn normalize(&mut self) {
        if self.quick_languages.is_empty() {
            self.quick_languages = vec![
                "简体中文".into(),
                "英语".into(),
                "日语".into(),
                "韩语".into(),
            ];
        }
        self.local_work_mode = if self.local_work_mode.eq_ignore_ascii_case("vision") {
            "vision".into()
        } else {
            "text_ocr".into()
        };
        self.download_source = if self.download_source.eq_ignore_ascii_case("global") {
            "global".into()
        } else {
            "cn".into()
        };
        self.ui_skin = match self.ui_skin.to_ascii_lowercase().as_str() {
            "shadcn" => "shadcn".into(),
            "capsule" => "capsule".into(),
            _ => "fluent".into(),
        };
        self.comp_sort_text = norm_comp_sort(&self.comp_sort_text).into();
        self.comp_sort_ocr = norm_comp_sort(&self.comp_sort_ocr).into();
        self.comp_sort_vision = norm_comp_sort(&self.comp_sort_vision).into();
        self.ocr_engine_mode = match self.ocr_engine_mode.to_ascii_lowercase().as_str() {
            "smart" => "smart".into(),
            "offline" => "offline".into(),
            _ => "system".into(),
        };
        self.ocr_idle_unload_seconds = if self.ocr_idle_unload_seconds < 0 {
            -1
        } else {
            self.ocr_idle_unload_seconds.clamp(0, 600)
        };
        self.tray_icon_style = self.tray_icon_style.clamp(1, 5);
        self.custom_tray_icon_path = self.custom_tray_icon_path.trim().to_string();
        if self.tray_icon_style == 5 && self.custom_tray_icon_path.is_empty() {
            self.tray_icon_style = 1;
        }
        self.idle_memory_trim_seconds = norm_idle_trim_seconds(self.idle_memory_trim_seconds);
        self.history_max_items = norm_history_max_items(self.history_max_items);
        self.unload_seconds = norm_model_unload_seconds(self.unload_seconds);
        self.vision_unload_seconds = norm_model_unload_seconds(self.vision_unload_seconds);
        self.unload_minutes = self.unload_seconds as f64 / 60.0;
        self.vision_unload_minutes = self.vision_unload_seconds as f64 / 60.0;
        self.ocr_copy_toast_seconds = norm_toast_seconds(self.ocr_copy_toast_seconds);
        self.model_unload_toast_seconds = norm_toast_seconds(self.model_unload_toast_seconds);
        self.ui_language = match self.ui_language.to_ascii_lowercase().as_str() {
            "zh-cn" | "zh_cn" | "zh-hans" | "chinesesimplified" => "zh-CN".into(),
            "zh-tw" | "zh_tw" | "zh-hk" | "zh-mo" | "zh-hant" | "chinesetraditional" => {
                "zh-TW".into()
            }
            "en" | "en-us" | "en-gb" | "english" => "en".into(),
            "ja" | "ja-jp" | "japanese" => "ja".into(),
            "ko" | "ko-kr" | "korean" => "ko".into(),
            _ => "auto".into(),
        };
        self.model_sort_order = norm_sort(&self.model_sort_order).into();
        self.vision_model_sort_order = norm_sort(&self.vision_model_sort_order).into();
        self.ocr_model_sort_order = norm_sort(&self.ocr_model_sort_order).into();
        self.popup_width = if self.popup_width < 460.0 {
            580.0
        } else {
            self.popup_width.clamp(460.0, 840.0)
        };
        self.popup_source_max_height = if self.popup_source_max_height <= 0.0 {
            96.0
        } else {
            self.popup_source_max_height.clamp(60.0, 420.0)
        };
        self.popup_result_max_height = if self.popup_result_max_height <= 0.0 {
            400.0
        } else {
            self.popup_result_max_height.clamp(220.0, 680.0)
        };
        self.ui_font_scale = if self.ui_font_scale <= 0.0 {
            1.0
        } else {
            self.ui_font_scale.clamp(0.85, 1.35)
        };
        self.popup_opacity = if self.popup_opacity <= 0.0 {
            1.0
        } else {
            self.popup_opacity
                .clamp(POPUP_OPACITY_MIN, POPUP_OPACITY_MAX)
        };
        self.popup_multi_mode = if self.popup_multi_mode.eq_ignore_ascii_case("auto_multi") {
            "auto_multi".into()
        } else {
            "pin_to_multi".into()
        };
        // 全屏放行白名单归一化为小写无 .exe 进程名并去重，永不因开关切换或重启被清空
        let mut norm_wl = Vec::with_capacity(self.dnd_fullscreen_whitelist.len());
        for raw in &self.dnd_fullscreen_whitelist {
            let p = crate::platform::dnd::normalize_process_name(raw);
            if !p.is_empty() && !norm_wl.iter().any(|x| x == &p) {
                norm_wl.push(p);
            }
        }
        self.dnd_fullscreen_whitelist = norm_wl;
        if !self.auto_direction
            && (self.secondary_target_language.trim().is_empty()
                || self.secondary_target_language == "英语")
        {
            self.secondary_target_language.clear();
        }
        self.secondary_target_language = self.secondary_target_language.trim().to_string();
        if self.secondary_target_language == self.target_language {
            self.secondary_target_language.clear();
        }
        self.auto_direction = !self.secondary_target_language.is_empty();
        self.sync_tts_voices();
        self.sync_active_profile_to_top_level();
    }

    pub fn load_from(path: &Path) -> Self {
        for attempt in 0..5 {
            if !path.exists() {
                let mut created = Self::default();
                created.normalize();
                let _ = created.save_to(path);
                return created;
            }
            match fs::read_to_string(path) {
                Ok(raw) => match parse_app_config_json(&raw) {
                    Ok(mut cfg) => {
                        cfg.normalize();
                        return cfg;
                    }
                    Err(e) => {
                        logger::log(format!(
                            "config.json parse failed ({}): {e}",
                            path.display()
                        ));
                        break; // 损坏，走备份兜底
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(e) => {
                    if attempt == 4 {
                        logger::log(format!(
                            "config.json read failed after retries ({}): {e}",
                            path.display()
                        ));
                        let mut def = Self::default();
                        def.normalize();
                        return def;
                    }
                    thread::sleep(Duration::from_millis(30));
                }
            }
        }
        if let Some(_bad_path) = backup_corrupt_config(path) {
            notify_corrupt_config_recovered();
        }
        let mut def = Self::default();
        def.normalize();
        def
    }

    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        self.save_to_with_encryptor(path, dpapi_encrypt_secret)
    }

    fn save_to_with_encryptor(
        &mut self,
        path: &Path,
        enc: impl FnMut(&str) -> io::Result<String>,
    ) -> io::Result<()> {
        self.sync_tts_voices();
        self.sync_active_profile_to_top_level();
        let mut to_save = self.clone();
        to_save.encrypt_secrets_with(enc)?;
        let json = serde_json::to_string_pretty(&to_save)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let tmp = tmp_path(path);
        let mut last_err = None;
        for _ in 0..5 {
            match fs::write(&tmp, &json).and_then(|_| atomic_replace(&tmp, path)) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(30));
                }
            }
        }
        let _ = fs::remove_file(&tmp);
        let err = last_err.unwrap_or_else(|| io::Error::other("config save failed"));
        logger::log(format!("config.json save failed ({}): {err}", path.display()));
        Err(err)
    }

    fn encrypt_secrets_with(
        &mut self,
        mut enc: impl FnMut(&str) -> io::Result<String>,
    ) -> io::Result<()> {
        self.api_key = enc(&self.api_key)?;
        for prof in &mut self.api_profiles {
            prof.api_key = enc(&prof.api_key)?;
        }
        Ok(())
    }

    fn decrypt_secrets(&mut self) {
        self.api_key = dpapi_decrypt_secret(&self.api_key);
        for prof in &mut self.api_profiles {
            prof.api_key = dpapi_decrypt_secret(&prof.api_key);
        }
    }

    /// 原子读-改-写：防止并发修改互相覆盖（遵循 §6.2 约束），遇 Windows 锁定自动重试 3 次。
    #[cfg(test)]
    pub fn update_at(path: &Path, mutate: impl FnOnce(&mut AppConfig)) -> io::Result<AppConfig> {
        let mut mutate_opt = Some(mutate);
        let mut last_err = None;
        for attempt in 0..3 {
            let read_res: io::Result<AppConfig> = if path.exists() {
                match fs::read_to_string(path) {
                    Ok(raw) => parse_app_config_json(&raw)
                        .map(|mut parsed| {
                            parsed.normalize();
                            parsed
                        })
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
                    Err(e) => Err(e),
                }
            } else {
                let mut def = Self::default();
                def.normalize();
                Ok(def)
            };

            let mut cfg = match read_res {
                Ok(c) => c,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(e),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        thread::sleep(Duration::from_millis(30));
                        continue;
                    }
                    break;
                }
            };

            if let Some(f) = mutate_opt.take() {
                f(&mut cfg);
            }
            cfg.normalize();
            match cfg.save_to(path) {
                Ok(()) => return Ok(cfg),
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("config update failed")))
    }
}

fn normalize_tts_lang_key(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let head = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or(trimmed);
    head.trim().to_ascii_lowercase()
}

fn norm_comp_sort(s: &str) -> &'static str {
    match s.to_ascii_lowercase().as_str() {
        "size_asc" | "sizeasc" => "size_asc",
        "size_desc" | "sizedesc" => "size_desc",
        "name_asc" | "name" => "name_asc",
        _ => "recommended",
    }
}

fn norm_sort(s: &str) -> &'static str {
    match s.to_ascii_lowercase().as_str() {
        "size_asc" | "sizeasc" => "size_asc",
        "name_asc" | "nameasc" | "name" => "name_asc",
        "name_desc" | "namedesc" => "name_desc",
        _ => "size_desc",
    }
}

pub fn norm_history_max_items(count: i32) -> i32 {
    if count <= 0 {
        100
    } else if count <= 75 {
        50
    } else if count <= 150 {
        100
    } else if count <= 350 {
        200
    } else if count <= 750 {
        500
    } else {
        1000
    }
}

pub fn norm_idle_trim_seconds(sec: i32) -> i32 {
    if sec <= 0 {
        0
    } else if sec <= 15 {
        10
    } else if sec <= 45 {
        30
    } else if sec <= 120 {
        60
    } else {
        300
    }
}

pub fn norm_model_unload_seconds(sec: i32) -> i32 {
    if sec <= 15 {
        10
    } else if sec <= 45 {
        30
    } else if sec <= 120 {
        60
    } else if sec <= 450 {
        300
    } else {
        600
    }
}

fn norm_toast_seconds(sec: f64) -> f64 {
    if sec <= 1.25 {
        1.0
    } else if sec <= 2.25 {
        1.5
    } else {
        3.0
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

const MAX_CORRUPT_CONFIG_BACKUPS: usize = 3;

fn format_bad_backup_timestamp() -> String {
    let dt = Zoned::now().datetime();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

fn backup_corrupt_config(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let prefix = format!("{file_name}.bad-");
    let ts = format_bad_backup_timestamp();
    let ts_prefix = format!("{prefix}{ts}");

    // 若同一秒内已有备份（含已被滚动清理掉首份无后缀文件的情况），取当前最大序号 + 1（零填充 3 位保证字典序严格等于时间序）
    let mut max_same_sec_seq: Option<u32> = None;
    if let Ok(rd) = fs::read_dir(parent) {
        for entry in rd.filter_map(|e| e.ok()) {
            if let Some(name) = entry.file_name().to_str()
                && let Some(rest) = name.strip_prefix(&ts_prefix)
            {
                if rest.is_empty() {
                    max_same_sec_seq = Some(max_same_sec_seq.unwrap_or(0));
                } else if let Some(num_str) = rest.strip_prefix('-')
                    && let Ok(n) = num_str.parse::<u32>()
                {
                    max_same_sec_seq = Some(max_same_sec_seq.map_or(n, |cur| cur.max(n)));
                }
            }
        }
    }

    let bad = match max_same_sec_seq {
        None => parent.join(&ts_prefix),
        Some(n) => parent.join(format!("{ts_prefix}-{:03}", n.saturating_add(1))),
    };

    if let Err(e) = fs::copy(path, &bad) {
        logger::log(format!(
            "Failed to back up corrupt config {} -> {}: {e}",
            path.display(),
            bad.display()
        ));
        return None;
    }
    logger::log(format!("Backed up corrupt config to {}", bad.display()));

    // 滚动保留最近 3 份 .bad-* 备份，清理更早的陈旧备份
    if let Ok(rd) = fs::read_dir(parent) {
        let mut backups: Vec<PathBuf> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix))
            })
            .collect();
        backups.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        if backups.len() > MAX_CORRUPT_CONFIG_BACKUPS {
            let remove_count = backups.len() - MAX_CORRUPT_CONFIG_BACKUPS;
            for old in backups.into_iter().take(remove_count) {
                let _ = fs::remove_file(old);
            }
        }
    }

    Some(bad)
}

fn notify_corrupt_config_recovered() {
    #[cfg(not(test))]
    {
        crate::core::i18n::apply("auto");
        let dark = crate::state::is_windows_dark_mode();
        crate::platform::toast::show_toast_categorized(
            "config",
            crate::core::i18n::t("Str_MsgCorruptConfigReset"),
            3.5,
            dark,
            true,
        );
    }
}

/// 递归清理 JSON 对象中的显式 `null` 键以及数组中的 `null` 元素，兼容原版 C# 写出的可空字段。
pub(crate) fn strip_json_nulls(val: &mut Value) {
    match val {
        Value::Object(map) => {
            map.retain(|_, v| !v.is_null());
            for v in map.values_mut() {
                strip_json_nulls(v);
            }
        }
        Value::Array(arr) => {
            arr.retain(|v| !v.is_null());
            for v in arr.iter_mut() {
                strip_json_nulls(v);
            }
        }
        _ => {}
    }
}

fn dpapi_encrypt_secret(plain: &str) -> io::Result<String> {
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with(DPAPI_PREFIX) {
        return Ok(trimmed.to_string());
    }
    let bytes = trimmed.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let res = unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if let Err(e) = res {
        logger::log(format!("DPAPI CryptProtectData failed: {e}"));
        return Err(io::Error::other(format!("DPAPI 密钥加密失败：{e}")));
    }
    if out_blob.pbData.is_null() || out_blob.cbData == 0 {
        if !out_blob.pbData.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
            }
        }
        logger::log("DPAPI CryptProtectData returned empty cipher blob");
        return Err(io::Error::other("DPAPI 密钥加密返回空密文"));
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let b64 = base64::engine::general_purpose::STANDARD.encode(slice);
    unsafe {
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
    }
    Ok(format!("{DPAPI_PREFIX}{b64}"))
}

fn dpapi_decrypt_secret(stored: &str) -> String {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(b64) = trimmed.strip_prefix(DPAPI_PREFIX) else {
        // 向下兼容旧版明文 config.json，下次保存时自动升级为 DPAPI 密文
        return trimmed.to_string();
    };
    let Ok(cipher) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
        logger::log("DPAPI secret base64 decode failed; clearing API key");
        return String::new();
    };
    if cipher.is_empty() {
        return String::new();
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let res = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if let Err(e) = res {
        logger::log(format!(
            "DPAPI CryptUnprotectData failed (machine/user changed or corrupt secret); clearing API key: {e}"
        ));
        return String::new();
    }
    
    if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
        let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
        let text = match String::from_utf8(slice.to_vec()) {
            Ok(s) => s,
            Err(e) => {
                logger::log(format!("DPAPI decrypted key is not valid UTF-8; clearing: {e}"));
                String::new()
            }
        };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
        }
        text
    } else {
        if !out_blob.pbData.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut _)));
            }
        }
        String::new()
    }
}

pub fn parse_app_config_json(raw: &str) -> Result<AppConfig, serde_json::Error> {
    let content = raw.trim_start_matches('\u{feff}');
    let mut val: Value = serde_json::from_str(content)?;
    strip_json_nulls(&mut val);
    let has_unload_secs = val
        .as_object()
        .is_some_and(|m| m.contains_key("UnloadSeconds"));
    let has_vision_unload_secs = val
        .as_object()
        .is_some_and(|m| m.contains_key("VisionUnloadSeconds"));
    let mut cfg: AppConfig = serde_json::from_value(val)?;
    if !has_unload_secs && cfg.unload_minutes > 0.0 {
        cfg.unload_seconds = (cfg.unload_minutes * 60.0).round() as i32;
    }
    if !has_vision_unload_secs && cfg.vision_unload_minutes > 0.0 {
        cfg.vision_unload_seconds = (cfg.vision_unload_minutes * 60.0).round() as i32;
    }
    cfg.decrypt_secrets();
    Ok(cfg)
}

/// 使用 Win32 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` 严格原子替换，
/// 失败时直接返回 `Err` 交由上层重试，绝不退化为非原子 `fs::copy`。
pub(crate) fn atomic_replace(tmp: &Path, dst: &Path) -> io::Result<()> {
    let src_w: Vec<u16> = tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|_| io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_csharp_compatibility() {
        // 模拟现版 C# v2.6.2 写出的典型 config.json（不含 UiSkin 字段）
        let csharp_json = r#"{
            "Hotkey": "Ctrl+Q",
            "OcrHotkey": "Alt+S",
            "Engine": "api",
            "LocalWorkMode": "vision",
            "ActiveProfile": "DeepSeek",
            "ApiProfiles": [
                {
                    "Name": "DeepSeek",
                    "Type": "openai",
                    "BaseUrl": "https://api.deepseek.com/v1",
                    "ApiKey": "sk-test",
                    "Model": "deepseek-chat"
                }
            ],
            "TargetLanguage": "简体中文",
            "SecondaryTargetLanguage": "简体中文",
            "PopupWidth": 420,
            "OcrCopyToastSeconds": 2.0,
            "TtsVoicesByLang": { "ZH": "Microsoft Xiaoxiao" }
        }"#;

        let mut cfg: AppConfig = serde_json::from_str(csharp_json).unwrap();
        cfg.normalize();

        // SyncActiveProfileToTopLevel 同步到顶层
        assert_eq!(cfg.api_base_url, "https://api.deepseek.com/v1");
        assert_eq!(cfg.api_model, "deepseek-chat");
        // 目标与反向语言相同 -> 自动清空反向语言并关 AutoDirection（防回退 §6.26）
        assert_eq!(cfg.secondary_target_language, "");
        assert!(!cfg.auto_direction);
        // 历史遗留 420 -> 迁移为 580
        assert_eq!(cfg.popup_width, 580.0);
        // Toast 时长规范到 1.0/1.5/3.0
        assert_eq!(cfg.ocr_copy_toast_seconds, 1.5);
        // TTS 大小写不敏感同步
        assert_eq!(cfg.get_tts_voice("zh-CN"), "Microsoft Xiaoxiao");
        assert_eq!(cfg.tts_voice_zh, "Microsoft Xiaoxiao");
        // 新增字段默认 fluent
        assert_eq!(cfg.ui_skin, "fluent");
    }

    #[test]
    fn corrupt_config_backs_up_to_timestamped_bad_and_rotates_max_three() {
        let dir = std::env::temp_dir().join(format!("qt_cfg_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        for i in 1..=5 {
            fs::write(&path, format!("{{broken json #{i}")).unwrap();
            let cfg = AppConfig::load_from(&path);
            assert_eq!(cfg.hotkey, "Ctrl+Q");
        }

        let mut backups: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("config.json.bad-"))
            })
            .collect();
        backups.sort();
        assert_eq!(backups.len(), 3, "expected at most 3 .bad-* backups");
        // 最新 3 份应为 #3, #4, #5
        let contents: Vec<String> = backups
            .iter()
            .map(|p| fs::read_to_string(p).unwrap())
            .collect();
        assert_eq!(
            contents,
            vec![
                "{broken json #3".to_string(),
                "{broken json #4".to_string(),
                "{broken json #5".to_string(),
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dpapi_failure_aborts_save_without_plaintext_fallback_and_keeps_old_config() {
        let dir = std::env::temp_dir().join(format!("qt_cfg_dpapi_err_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let mut old_cfg = AppConfig {
            hotkey: "Alt+Q".into(),
            ..Default::default()
        };
        old_cfg.save_to(&path).unwrap();
        let old_disk = fs::read_to_string(&path).unwrap();

        let mut next_cfg = old_cfg.clone();
        next_cfg.hotkey = "Ctrl+Shift+Q".into();
        next_cfg.api_key = "sk-never-leak-plaintext".into();
        next_cfg.api_profiles = vec![ApiProfile {
            name: "LeakTest".into(),
            api_type: "openai".into(),
            base_url: "https://api.example.com/v1".into(),
            api_key: "sk-profile-never-leak".into(),
            model: "gpt-test".into(),
        }];

        let err = next_cfg
            .save_to_with_encryptor(&path, |_plain| {
                Err(io::Error::other("simulated CryptProtectData failure"))
            })
            .expect_err("expected DPAPI failure to abort save");
        assert!(err.to_string().contains("CryptProtectData"));

        let after_disk = fs::read_to_string(&path).unwrap();
        assert_eq!(after_disk, old_disk, "old config.json must remain untouched");
        assert!(!after_disk.contains("sk-never-leak-plaintext"));
        assert!(!after_disk.contains("sk-profile-never-leak"));
        assert!(!tmp_path(&path).exists(), "no .tmp file may remain");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_update_preserves_other_fields() {
        let dir = std::env::temp_dir().join(format!("qt_cfg_upd_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        let mut init = AppConfig {
            selected_model: "Qwen3-4B.gguf".into(),
            ..Default::default()
        };
        init.save_to(&path).unwrap();

        let updated = AppConfig::update_at(&path, |c| {
            c.theme = "dark".into();
            c.ui_skin = "capsule".into();
        })
        .unwrap();

        assert_eq!(updated.selected_model, "Qwen3-4B.gguf");
        assert_eq!(updated.theme, "dark");
        assert_eq!(updated.ui_skin, "capsule");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn csharp_config_with_explicit_nulls_and_legacy_tts_migrates_cleanly() {
        let dir = std::env::temp_dir().join(format!("qt_cfg_null_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // 模拟原版 C# 含多处显式 null 字段且不含 TtsVoicesByLang 的旧版 config.json
        let legacy_json = r#"{
            "Hotkey": "Ctrl+Q",
            "OcrCopyHotkey": null,
            "QuickLanguages": null,
            "DndBlacklistProcesses": null,
            "CustomModelPaths": null,
            "CustomVisionModels": null,
            "HiddenTextModels": null,
            "ApiProfiles": [
                {
                    "Name": "Custom",
                    "Type": "openai",
                    "BaseUrl": null,
                    "ApiKey": "sk-legacy",
                    "Model": null
                }
            ],
            "ActiveProfile": "Custom",
            "SecondaryTargetLanguage": null,
            "AutoDirection": false,
            "TtsVoiceZh": "Microsoft Xiaoxiao",
            "TtsVoiceEn": "Microsoft Aria",
            "TtsVoicesByLang": null
        }"#;
        fs::write(&path, legacy_json).unwrap();

        let cfg = AppConfig::load_from(&path);
        // 不应被判定为损坏而生成 .bad
        assert!(!dir.join("config.json.bad").exists());
        assert_eq!(cfg.hotkey, "Ctrl+Q");
        assert_eq!(cfg.quick_languages.len(), 4);
        assert_eq!(cfg.api_profiles.len(), 1);
        assert_eq!(cfg.api_key, "sk-legacy");
        assert_eq!(cfg.secondary_target_language, "");
        assert!(!cfg.auto_direction);
        // 旧版 TtsVoiceZh / TtsVoiceEn 必须迁移保留，不能被默认 Huihui / Zira 覆盖
        assert_eq!(cfg.tts_voice_zh, "Microsoft Xiaoxiao");
        assert_eq!(cfg.tts_voice_en, "Microsoft Aria");
        assert_eq!(cfg.get_tts_voice("zh"), "Microsoft Xiaoxiao");
        assert_eq!(cfg.get_tts_voice("en"), "Microsoft Aria");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_unload_minutes_migrates_to_seconds_and_idle_trim_defaults() {
        let legacy_json = r#"{
            "UnloadPolicy": "afterMinutes",
            "UnloadMinutes": 0.5,
            "VisionUnloadPolicy": "afterMinutes",
            "VisionUnloadMinutes": 10.0,
            "ModelSortOrder": "sizeAsc"
        }"#;
        let mut cfg = parse_app_config_json(legacy_json).unwrap();
        cfg.normalize();
        assert_eq!(cfg.unload_seconds, 30);
        assert_eq!(cfg.vision_unload_seconds, 600);
        assert_eq!(cfg.model_sort_order, "size_asc");
        assert!(cfg.idle_memory_trim_enabled);
        assert_eq!(cfg.idle_memory_trim_seconds, 60);

        let modern_json = r#"{
            "UnloadPolicy": "afterMinutes",
            "UnloadMinutes": 5.0,
            "UnloadSeconds": 10,
            "IdleMemoryTrimEnabled": false,
            "IdleMemoryTrimSeconds": 0
        }"#;
        let mut cfg2 = parse_app_config_json(modern_json).unwrap();
        cfg2.normalize();
        assert_eq!(cfg2.unload_seconds, 10);
        assert!(!cfg2.idle_memory_trim_enabled);
        assert_eq!(cfg2.idle_memory_trim_seconds, 0);
    }

    #[test]
    fn dpapi_encrypts_on_save_and_handles_legacy_and_corrupt_secrets() {
        let dir = std::env::temp_dir().join(format!("qt_cfg_dpapi_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        // 1. 保存时将 api_key 与 api_profiles 中非空密钥加密为 dpapi:<base64>
        let mut cfg = AppConfig::default();
        cfg.api_key = "sk-top-secret-123".into();
        cfg.active_profile = "DeepSeek".into();
        cfg.api_profiles = vec![
            ApiProfile {
                name: "DeepSeek".into(),
                api_type: "openai".into(),
                base_url: "https://api.deepseek.com/v1".into(),
                api_key: "sk-top-secret-123".into(),
                model: "deepseek-chat".into(),
            },
            ApiProfile {
                name: "Baidu".into(),
                api_type: "baidu".into(),
                base_url: String::new(),
                api_key: "12345:abcdef".into(),
                model: String::new(),
            },
        ];
        cfg.save_to(&path).unwrap();

        let disk_raw = fs::read_to_string(&path).unwrap();
        assert!(!disk_raw.contains("sk-top-secret-123"));
        assert!(!disk_raw.contains("12345:abcdef"));
        assert!(disk_raw.contains("dpapi:"));
        // 内存中保持明文不变
        assert_eq!(cfg.api_key, "sk-top-secret-123");

        // 重新读取自动解密回明文
        let loaded = AppConfig::load_from(&path);
        assert_eq!(loaded.api_key, "sk-top-secret-123");
        assert_eq!(loaded.api_profiles[0].api_key, "sk-top-secret-123");
        assert_eq!(loaded.api_profiles[1].api_key, "12345:abcdef");

        // 2. 兼容无 dpapi: 前缀的旧明文，下次保存自动升级成密文
        let legacy_json = r#"{
            "Hotkey": "Ctrl+Q",
            "ApiKey": "sk-legacy-plain",
            "ActiveProfile": "Legacy",
            "ApiProfiles": [{"Name":"Legacy","Type":"openai","BaseUrl":"https://api.openai.com/v1","ApiKey":"sk-legacy-plain","Model":"gpt-4o-mini"}]
        }"#;
        fs::write(&path, legacy_json).unwrap();
        let mut migrated = AppConfig::load_from(&path);
        assert_eq!(migrated.api_key, "sk-legacy-plain");
        migrated.save_to(&path).unwrap();
        let upgraded_raw = fs::read_to_string(&path).unwrap();
        assert!(!upgraded_raw.contains("sk-legacy-plain"));
        assert!(upgraded_raw.contains("dpapi:"));

        // 3. 换机/损坏密文解密失败时仅置空对应密钥，不崩溃、不重置整份配置
        let foreign_json = r#"{
            "Hotkey": "Alt+Q",
            "ApiKey": "dpapi:bm90LWEtdmFsaWQtZHBhcGktYmxvYg==",
            "ActiveProfile": "Other",
            "ApiProfiles": [{"Name":"Other","Type":"openai","BaseUrl":"https://api.deepseek.com/v1","ApiKey":"dpapi:!!!invalid!!!","Model":"deepseek-chat"}]
        }"#;
        fs::write(&path, foreign_json).unwrap();
        let recovered = AppConfig::load_from(&path);
        assert_eq!(recovered.hotkey, "Alt+Q");
        assert_eq!(recovered.api_key, "");
        assert_eq!(recovered.api_profiles[0].api_key, "");
        assert_eq!(recovered.api_profiles[0].base_url, "https://api.deepseek.com/v1");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn popup_multi_mode_defaults_and_normalizes_compatibly() {
        let mut legacy = parse_app_config_json(r#"{"Hotkey":"Ctrl+Q"}"#).unwrap();
        legacy.normalize();
        assert_eq!(legacy.popup_multi_mode, "pin_to_multi");

        let mut auto = parse_app_config_json(r#"{"PopupMultiMode":"AUTO_MULTI"}"#).unwrap();
        auto.normalize();
        assert_eq!(auto.popup_multi_mode, "auto_multi");

        let mut invalid = parse_app_config_json(r#"{"PopupMultiMode":"weird"}"#).unwrap();
        invalid.normalize();
        assert_eq!(invalid.popup_multi_mode, "pin_to_multi");
    }

    #[test]
    fn wave7_config_fields_default_normalize_and_preserve_whitelist() {
        let mut legacy = parse_app_config_json(r#"{"Hotkey":"Ctrl+Q"}"#).unwrap();
        legacy.normalize();
        assert!(legacy.dnd_fullscreen_whitelist.is_empty());
        assert!(!legacy.popup_hide_source);
        assert!(!legacy.popup_show_mode_tabs);

        let mut cfg = parse_app_config_json(
            r#"{
                "DndFullscreenGame": false,
                "DndFullscreenVideo": false,
                "DndFullscreenWhitelist": ["  C:\\Games\\YuanShen.EXE ", "yuanshen", "Chrome.exe", "", "chrome"],
                "PopupHideSource": true,
                "PopupShowModeTabs": true
            }"#,
        )
        .unwrap();
        cfg.normalize();
        // 关闭全屏开关后白名单依然完整保留、归一化且去重
        assert_eq!(cfg.dnd_fullscreen_whitelist, vec!["yuanshen", "chrome"]);
        assert!(cfg.popup_hide_source);
        assert!(cfg.popup_show_mode_tabs);
    }
}
