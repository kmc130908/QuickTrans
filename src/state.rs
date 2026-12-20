use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use async_channel::Sender;
use gpui_kit::Global;

use crate::core::config::{AppConfig, VisionModelEntry};
use crate::core::downloader::DownloadQueueService;
use crate::core::{i18n, logger, updater};
use crate::engine::gguf::{self, ModelInfo};
use crate::engine::llama::LlamaEngineManager;
use crate::engine::ocr_worker::{self, OcrModelSetInfo};
use crate::styles::{AppStyleState, StylePreset};
use crate::win_bridge::{BridgeCommand, NativeEvent, TrayMenuSnapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModelScanCacheKey {
    custom_model_paths: Vec<String>,
    hidden_text_models: Vec<String>,
    custom_vision_models: Vec<VisionModelEntry>,
    hidden_vision_models: Vec<String>,
    custom_ocr_model_dirs: Vec<String>,
    hidden_ocr_models: Vec<String>,
    ocr_model_sort_order: String,
    dir_stamp: u64,
}

#[derive(Clone)]
struct CachedModelScan {
    key: ModelScanCacheKey,
    text_models: Vec<ModelInfo>,
    vision_models: Vec<ModelInfo>,
    ocr_models: Vec<OcrModelSetInfo>,
}

/// 单进程全局运行时中枢：彻底替代原 C# 版 20+ 条命名管道 IPC 与 7 种 UI 子进程胶水
pub struct AppRuntime {
    pub base_dir: PathBuf,
    pub config_path: PathBuf,
    pub history_path: PathBuf,
    pub ocr_history_path: PathBuf,
    pub config: Mutex<AppConfig>,
    pub tokio: tokio::runtime::Runtime,
    pub engine: Arc<LlamaEngineManager>,
    pub local_infer_lock: Arc<tokio::sync::Mutex<()>>,
    pub downloader: Arc<DownloadQueueService>,
    pub native_tx: Sender<NativeEvent>,
    pub bridge_cmd_tx: Mutex<Option<std::sync::mpsc::Sender<BridgeCommand>>>,
    hotkeys_suspended: std::sync::atomic::AtomicBool,
    model_scan_cache: Mutex<Option<CachedModelScan>>,
}

#[derive(Clone)]
pub struct GlobalRuntime(pub Arc<AppRuntime>);
impl Global for GlobalRuntime {}

impl AppRuntime {
    pub fn try_new(native_tx: Sender<NativeEvent>) -> Result<Arc<Self>, String> {
        let base_dir = resolve_base_dir();
        logger::init(&base_dir);
        logger::log(format!("AppRuntime init: base_dir={}", base_dir.display()));
        gguf::ensure_and_migrate_model_dirs(&base_dir);
        let config_path = base_dir.join("config.json");
        let history_path = base_dir.join("history.json");
        let ocr_history_path = base_dir.join("ocr_history.json");

        let mut cfg = AppConfig::load_from(&config_path);
        cfg.normalize();
        i18n::apply(&cfg.ui_language);
        crate::win_bridge::set_active_app_icon(cfg.tray_icon_style, &cfg.custom_tray_icon_path);

        let tokio = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("qt-tokio")
            .build()
            .map_err(|e| format!("build tokio runtime failed: {e}"))?;

        let engine = Arc::new(LlamaEngineManager::new(
            base_dir.clone(),
            &cfg.engine_variant,
        ));
        let downloader = Arc::new(DownloadQueueService::new(base_dir.clone()));

        Ok(Arc::new(Self {
            base_dir,
            config_path,
            history_path,
            ocr_history_path,
            config: Mutex::new(cfg),
            tokio,
            engine,
            local_infer_lock: Arc::new(tokio::sync::Mutex::new(())),
            downloader,
            native_tx,
            bridge_cmd_tx: Mutex::new(None),
            hotkeys_suspended: std::sync::atomic::AtomicBool::new(false),
            model_scan_cache: Mutex::new(None),
        }))
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn invalidate_model_scan_cache(&self) {
        *self
            .model_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn update_config(
        &self,
        mutate: impl FnOnce(&mut AppConfig),
    ) -> Result<AppConfig, String> {
        let (snap, icon_changed, lang_changed, model_scan_changed) = {
            let mut guard = self.config.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.clone();
            let mut candidate = prev.clone();
            mutate(&mut candidate);
            candidate.normalize();

            let icon_changed = prev.tray_icon_style != candidate.tray_icon_style
                || prev.custom_tray_icon_path != candidate.custom_tray_icon_path;
            let lang_changed = !prev.ui_language.eq_ignore_ascii_case(&candidate.ui_language);
            let model_scan_changed = model_scan_config_changed(&prev, &candidate);

            candidate
                .save_to(&self.config_path)
                .map_err(|e| e.to_string())?;
            *guard = candidate.clone();
            (candidate, icon_changed, lang_changed, model_scan_changed)
        };

        if lang_changed {
            i18n::apply(&snap.ui_language);
        }
        self.engine.set_variant(&snap.engine_variant);
        if model_scan_changed {
            self.invalidate_model_scan_cache();
        }
        if icon_changed || lang_changed {
            self.refresh_tray();
        }
        Ok(snap)
    }

    pub fn save_full_config(&self, mut next: AppConfig) -> Result<AppConfig, String> {
        next.normalize();
        let (
            prev_history_max,
            engine_or_mode_changed,
            icon_changed,
            hotkeys_changed,
            lang_changed,
            autostart_changed,
            model_scan_changed,
        ) = {
            let mut guard = self.config.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.clone();
            let engine_or_mode_changed =
                !prev.local_work_mode.eq_ignore_ascii_case(&next.local_work_mode)
                    || !prev.engine.eq_ignore_ascii_case(&next.engine)
                    || !prev.engine_variant.eq_ignore_ascii_case(&next.engine_variant)
                    || !prev.selected_model.eq_ignore_ascii_case(&next.selected_model)
                    || !prev
                        .selected_vision_model
                        .eq_ignore_ascii_case(&next.selected_vision_model)
                    || prev.use_gpu != next.use_gpu
                    || prev.gpu_layers != next.gpu_layers
                    || prev.context_size != next.context_size;

            let icon_changed = prev.tray_icon_style != next.tray_icon_style
                || prev.custom_tray_icon_path != next.custom_tray_icon_path;
            let hotkeys_changed = prev.hotkey != next.hotkey
                || prev.ocr_hotkey != next.ocr_hotkey
                || prev.ocr_copy_hotkey != next.ocr_copy_hotkey
                || prev.replace_hotkey != next.replace_hotkey
                || prev.double_ctrl_c_enabled != next.double_ctrl_c_enabled;
            let lang_changed = !prev.ui_language.eq_ignore_ascii_case(&next.ui_language);
            let autostart_changed = prev.auto_start != next.auto_start;
            let model_scan_changed = model_scan_config_changed(&prev, &next);

            next.save_to(&self.config_path).map_err(|e| e.to_string())?;
            *guard = next.clone();
            (
                prev.history_max_items,
                engine_or_mode_changed,
                icon_changed,
                hotkeys_changed,
                lang_changed,
                autostart_changed,
                model_scan_changed,
            )
        };

        if next.history_max_items < prev_history_max {
            crate::core::history::trim_to_limit(
                &self.history_path,
                &self.ocr_history_path,
                next.history_max_items.max(1) as usize,
            );
        }
        if lang_changed {
            i18n::apply(&next.ui_language);
        }
        if model_scan_changed {
            self.invalidate_model_scan_cache();
        }
        self.engine.set_variant(&next.engine_variant);
        if engine_or_mode_changed {
            self.engine.unload_background();
            if next.is_vision_work_mode() {
                let rt_handle = self.tokio.handle().clone();
                rt_handle.spawn(async {
                    ocr_worker::shutdown_worker().await;
                });
            }
        }
        if icon_changed {
            crate::win_bridge::set_active_app_icon(next.tray_icon_style, &next.custom_tray_icon_path);
            let shortcut_ico = if next.tray_icon_style == 5 && !next.custom_tray_icon_path.is_empty()
            {
                Some(PathBuf::from(&next.custom_tray_icon_path))
            } else {
                None
            };
            crate::win_bridge::update_shortcut_icons_async(shortcut_ico);
        }
        if hotkeys_changed {
            self.apply_hotkeys_from_config(&next);
        }
        if icon_changed || lang_changed {
            self.refresh_tray();
        }
        if autostart_changed {
            crate::platform::autostart::sync(next.auto_start);
        }
        Ok(next)
    }

    fn scanned_models_cached(
        &self,
        cfg: &AppConfig,
    ) -> (Vec<ModelInfo>, Vec<ModelInfo>, Vec<OcrModelSetInfo>) {
        let key = ModelScanCacheKey {
            custom_model_paths: cfg.custom_model_paths.clone(),
            hidden_text_models: cfg.hidden_text_models.clone(),
            custom_vision_models: cfg.custom_vision_models.clone(),
            hidden_vision_models: cfg.hidden_vision_models.clone(),
            custom_ocr_model_dirs: cfg.custom_ocr_model_dirs.clone(),
            hidden_ocr_models: cfg.hidden_ocr_models.clone(),
            ocr_model_sort_order: cfg.ocr_model_sort_order.clone(),
            dir_stamp: compute_model_dirs_stamp(&self.base_dir),
        };
        if let Some(hit) = self
            .model_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|c| c.key == key)
            .cloned()
        {
            return (hit.text_models, hit.vision_models, hit.ocr_models);
        }

        let text_models =
            gguf::scan_text_models(&self.base_dir, &cfg.custom_model_paths, &cfg.hidden_text_models);
        let vision_models = gguf::scan_vision_models(
            &self.base_dir,
            &cfg.custom_vision_models,
            &cfg.hidden_vision_models,
        );
        let mut ocr_models = ocr_worker::scan_ocr_models(
            &self.base_dir,
            &cfg.custom_ocr_model_dirs,
            &cfg.hidden_ocr_models,
        );
        ocr_worker::sort_ocr_models(&mut ocr_models, &cfg.ocr_model_sort_order);

        *self
            .model_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedModelScan {
            key,
            text_models: text_models.clone(),
            vision_models: vision_models.clone(),
            ocr_models: ocr_models.clone(),
        });
        (text_models, vision_models, ocr_models)
    }

    pub fn build_tray_snapshot(&self) -> TrayMenuSnapshot {
        let cfg = self.config_snapshot();
        let (text_models, vision_models, ocr_models) = self.scanned_models_cached(&cfg);
        let is_local = !cfg.engine.eq_ignore_ascii_case("api");
        let is_vision = cfg.is_vision_work_mode();
        let vision_takeover = is_local && is_vision && {
            if !cfg.selected_vision_model.trim().is_empty() {
                vision_models
                    .iter()
                    .find(|m| m.display_name.eq_ignore_ascii_case(&cfg.selected_vision_model))
                    .or_else(|| vision_models.first())
                    .is_some_and(|m| m.has_vision())
            } else {
                vision_models.first().is_some_and(|m| m.has_vision())
            }
        };

        let selected_ocr = if cfg.selected_ocr_model.is_empty() {
            ocr_models.first().map(|m| m.display_name.clone()).unwrap_or_default()
        } else {
            cfg.selected_ocr_model.clone()
        };

        TrayMenuSnapshot {
            tray_icon_style: cfg.tray_icon_style.clamp(1, 5),
            custom_tray_icon_path: cfg.custom_tray_icon_path.clone(),
            hotkey_ocr: cfg.ocr_hotkey.clone(),
            hotkey_ocr_copy: cfg.ocr_copy_hotkey.clone(),
            is_local_engine: is_local,
            is_vision_mode: is_vision,
            vision_takeover,
            text_models: text_models
                .into_iter()
                .map(|m| {
                    let active = m.display_name.eq_ignore_ascii_case(&cfg.selected_model);
                    (m.display_name, active, m.is_custom_path)
                })
                .collect(),
            vision_models: vision_models
                .into_iter()
                .map(|m| {
                    let active = m
                        .display_name
                        .eq_ignore_ascii_case(&cfg.selected_vision_model);
                    (m.display_name, active, m.is_custom_path)
                })
                .collect(),
            ocr_models: ocr_models
                .into_iter()
                .map(|m| {
                    let active = m.display_name.eq_ignore_ascii_case(&selected_ocr);
                    (m.display_name, active, m.is_external)
                })
                .collect(),
            api_profiles: cfg
                .api_profiles
                .iter()
                .map(|p| {
                    let active = p.name == cfg.active_profile;
                    (p.name.clone(), p.api_type.clone(), active)
                })
                .collect(),
            version: updater::CURRENT_VERSION.to_string(),
            has_pending_update: updater::has_pending_update(&self.base_dir),
            open_popup_count: crate::win_bridge::open_popup_count(),
            last_fullscreen_blocked: crate::platform::dnd::last_unwhitelisted_fullscreen_blocked(
                &cfg.dnd_fullscreen_whitelist,
            ),
        }
    }

    pub fn refresh_tray(&self) {
        // BridgeCommand::RefreshTray 仅更新 Win32 托盘图标与 Tooltip，无需扫描磁盘模型文件
        let cfg = self.config_snapshot();
        let snap = TrayMenuSnapshot {
            tray_icon_style: cfg.tray_icon_style.clamp(1, 5),
            custom_tray_icon_path: cfg.custom_tray_icon_path,
            hotkey_ocr: String::new(),
            hotkey_ocr_copy: String::new(),
            is_local_engine: false,
            is_vision_mode: false,
            vision_takeover: false,
            text_models: Vec::new(),
            vision_models: Vec::new(),
            ocr_models: Vec::new(),
            api_profiles: Vec::new(),
            version: updater::CURRENT_VERSION.to_string(),
            has_pending_update: false,
            open_popup_count: 0,
            last_fullscreen_blocked: None,
        };
        if let Some(tx) = self
            .bridge_cmd_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(BridgeCommand::RefreshTray(snap));
        }
    }

    pub fn set_bridge_cmd_tx(&self, tx: std::sync::mpsc::Sender<BridgeCommand>) {
        *self.bridge_cmd_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    pub fn set_hotkeys_suspended(&self, suspended: bool) {
        let prev = self
            .hotkeys_suspended
            .swap(suspended, std::sync::atomic::Ordering::AcqRel);
        if suspended {
            if !prev
                && let Some(tx) = self
                    .bridge_cmd_tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
            {
                let _ = tx.send(BridgeCommand::SuspendHotkeys);
            }
        } else if prev {
            let cfg = self.config_snapshot();
            self.apply_hotkeys_from_config(&cfg);
        }
    }

    pub fn apply_hotkeys_from_config(&self, cfg: &AppConfig) {
        if self
            .hotkeys_suspended
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        if let Some(tx) = self
            .bridge_cmd_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(BridgeCommand::ReloadHotkeys {
                translate: cfg.hotkey.clone(),
                ocr: cfg.ocr_hotkey.clone(),
                ocr_copy: cfg.ocr_copy_hotkey.clone(),
                replace: cfg.replace_hotkey.clone(),
                double_ctrl_c: cfg.double_ctrl_c_enabled,
            });
        }
    }

    pub fn style_from_config(cfg: &AppConfig) -> AppStyleState {
        let preset = match cfg.ui_skin.to_ascii_lowercase().as_str() {
            "shadcn" => StylePreset::ShadcnCompact,
            "capsule" => StylePreset::SoftCapsule,
            _ => StylePreset::Win11Fluent,
        };
        let dark = match cfg.theme.to_ascii_lowercase().as_str() {
            "dark" => true,
            "light" => false,
            _ => is_windows_dark_mode(),
        };
        AppStyleState {
            preset,
            dark,
            opacity: cfg
                .popup_opacity
                .clamp(
                    crate::core::config::POPUP_OPACITY_MIN,
                    crate::core::config::POPUP_OPACITY_MAX,
                ) as f32,
            font_scale: cfg.ui_font_scale.clamp(0.85, 1.35) as f32,
        }
    }

    /// 秒切模型：只改配置并立即卸载旧引擎，不在点击瞬间拉起新 llama-server（防回退 §6.1）
    pub fn switch_model_instant(
        &self,
        model_name: &str,
        is_vision: bool,
    ) -> Result<AppConfig, String> {
        let res = self.update_config(|c| {
            c.engine = "local".into();
            if is_vision {
                c.local_work_mode = "vision".into();
                c.selected_vision_model = model_name.to_string();
            } else {
                c.local_work_mode = "text_ocr".into();
                c.selected_model = model_name.to_string();
            }
        })?;
        self.engine.unload_background();
        if is_vision {
            let rt_handle = self.tokio.handle().clone();
            rt_handle.spawn(async {
                ocr_worker::shutdown_worker().await;
            });
        }
        Ok(res)
    }

    /// 确保本地引擎按当前配置就绪，返回 baseUrl（复用已加载实例，防回退 §6.1）
    pub async fn ensure_local_engine(&self) -> Result<(String, ModelInfo), String> {
        let cfg = self.config_snapshot();
        let model = gguf::resolve_selected_model(&self.base_dir, &cfg).ok_or_else(|| {
            if cfg.is_vision_work_mode() {
                "未找到视觉一体模型（vision-models 目录为空），请先在下载中心安装模型或切换为纯文本模式。".to_string()
            } else {
                "未找到本地翻译模型（text-models 目录为空），请先在下载中心下载模型，或切换为在线接口。".to_string()
            }
        })?;

        // 若配置中选定模型已不存在而回退到了最大可用模型，则同步回写 config.json（P1-16）
        let need_writeback = if cfg.is_vision_work_mode() {
            !cfg.selected_vision_model
                .eq_ignore_ascii_case(&model.display_name)
        } else {
            !cfg.selected_model.eq_ignore_ascii_case(&model.display_name)
        };
        if need_writeback {
            let resolved_name = model.display_name.clone();
            let is_vision = cfg.is_vision_work_mode();
            if let Err(e) = self.update_config(|c| {
                if is_vision {
                    c.selected_vision_model = resolved_name;
                } else {
                    c.selected_model = resolved_name;
                }
            }) {
                logger::log(format!("ensure_local_engine writeback config failed: {e}"));
            }
        }

        let gpu_layers = if cfg.use_gpu && self.engine.has_gpu_backend() {
            let eng_probe = self.engine.clone();
            let gpu_ok = tokio::task::spawn_blocking(move || eng_probe.probe_gpu().ok)
                .await
                .unwrap_or(false);
            if gpu_ok {
                cfg.gpu_layers.max(1)
            } else {
                0
            }
        } else {
            0
        };
        self.engine
            .load(
                &model.file_path,
                gpu_layers,
                cfg.context_size,
                model.mmproj_path.as_deref(),
            )
            .await
            .inspect_err(|e| logger::log(format!("ensure_local_engine failed: {e}")))?;
        logger::log(format!(
            "ensure_local_engine ready: model={} url={}",
            model.file_path.display(),
            self.engine.base_url()
        ));
        Ok((self.engine.base_url(), model))
    }

    pub fn engine_display_label(&self, cfg: &AppConfig) -> String {
        if cfg.engine.eq_ignore_ascii_case("api") {
            if !cfg.active_profile.trim().is_empty() {
                return format!("API · {}", cfg.active_profile);
            }
            return format!("API · {}", cfg.api_type.to_uppercase());
        }
        let name = cfg.active_local_model_name();
        if name.is_empty() {
            if cfg.is_vision_work_mode() {
                "本地视觉模型".into()
            } else {
                "本地模型".into()
            }
        } else {
            format!(
                "{} · {}",
                if cfg.is_vision_work_mode() {
                    "视觉"
                } else {
                    "本地"
                },
                name
            )
        }
    }

    pub fn check_idle_unload_tick(&self) {
        let cfg = self.config_snapshot();
        if self.engine.should_idle_unload(
            cfg.active_unload_policy(),
            cfg.active_unload_seconds(),
            cfg.prewarm_model,
        ) {
            let (is_vision, model_name) = self.engine.loaded_model_toast_label();
            logger::log(format!(
                "Idle unload triggered for local llama-server (vision={is_vision}, model={model_name})"
            ));
            // 异步非阻塞卸载，防止同步等待子进程退出阻塞 2 个 tokio worker
            self.engine.unload_background();
            if cfg.model_unload_toast_enabled {
                let dark = Self::style_from_config(&cfg).dark;
                let msg = format_unload_toast(is_vision, &model_name, false);
                crate::platform::toast::show_toast(msg, cfg.model_unload_toast_seconds, dark);
            }
        }
    }
}

fn model_scan_config_changed(a: &AppConfig, b: &AppConfig) -> bool {
    a.custom_model_paths != b.custom_model_paths
        || a.hidden_text_models != b.hidden_text_models
        || a.custom_vision_models != b.custom_vision_models
        || a.hidden_vision_models != b.hidden_vision_models
        || a.custom_ocr_model_dirs != b.custom_ocr_model_dirs
        || a.hidden_ocr_models != b.hidden_ocr_models
        || a.ocr_model_sort_order != b.ocr_model_sort_order
}

fn compute_model_dirs_stamp(base_dir: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    for rel in ["text-models", "vision-models", "ocr-models"] {
        let dir = base_dir.join(rel);
        hash_dir_meta(&dir, true, &mut hasher);
    }
    hasher.finish()
}

fn hash_dir_meta(dir: &Path, include_subdirs: bool, hasher: &mut DefaultHasher) {
    let Ok(meta) = fs::metadata(dir) else {
        0u8.hash(hasher);
        return;
    };
    1u8.hash(hasher);
    if let Ok(m) = meta.modified()
        && let Ok(dur) = m.duration_since(UNIX_EPOCH)
    {
        dur.as_nanos().hash(hasher);
    }
    if include_subdirs
        && let Ok(rd) = fs::read_dir(dir)
    {
        let mut count = 0usize;
        for entry in rd.filter_map(|e| e.ok()) {
            count += 1;
            if let Ok(ft) = entry.file_type()
                && ft.is_dir()
                && let Ok(sub_meta) = entry.metadata()
                && let Ok(m) = sub_meta.modified()
                && let Ok(dur) = m.duration_since(UNIX_EPOCH)
            {
                entry.file_name().hash(hasher);
                dur.as_nanos().hash(hasher);
            }
        }
        count.hash(hasher);
    }
}

pub fn format_unload_toast(is_vision: bool, model_name: &str, on_popup_close: bool) -> String {
    let kind = if is_vision { "视觉模型" } else { "文本模型" };
    let target = if model_name.is_empty() {
        kind.to_string()
    } else {
        format!("{kind}「{model_name}」")
    };
    if on_popup_close {
        format!("浮窗已关闭，{target}已释放显存")
    } else {
        format!("{target}闲置已自动卸载，显存已释放")
    }
}

fn resolve_base_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("QUICKTRANS_HOME") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return p;
        }
    }
    
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 读取 Windows 注册表 AppsUseLightTheme 判断系统深浅色
pub fn is_windows_dark_mode() -> bool {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && data == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::parse_app_config_json;
    use std::sync::Barrier;

    fn new_test_runtime(dir: &Path, config_path: PathBuf, init_cfg: AppConfig) -> Arc<AppRuntime> {
        let (tx, _rx) = async_channel::unbounded();
        let tokio = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        Arc::new(AppRuntime {
            base_dir: dir.to_path_buf(),
            config_path,
            history_path: dir.join("history.json"),
            ocr_history_path: dir.join("ocr_history.json"),
            config: Mutex::new(init_cfg),
            tokio,
            engine: Arc::new(LlamaEngineManager::new(dir.to_path_buf(), "gpu")),
            local_infer_lock: Arc::new(tokio::sync::Mutex::new(())),
            downloader: Arc::new(DownloadQueueService::new(dir.to_path_buf())),
            native_tx: tx,
            bridge_cmd_tx: Mutex::new(None),
            hotkeys_suspended: std::sync::atomic::AtomicBool::new(false),
            model_scan_cache: Mutex::new(None),
        })
    }

    #[test]
    fn save_failure_does_not_overwrite_in_memory_config() {
        let dir = std::env::temp_dir().join(format!("qt_state_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        // 将 config_path 故意指向一个目录，模拟写盘替换失败
        let bad_config_path = dir.join("config_is_dir");
        fs::create_dir_all(&bad_config_path).unwrap();

        let init_cfg = AppConfig {
            hotkey: "Ctrl+Q".into(),
            popup_opacity: 1.0,
            ..Default::default()
        };
        let rt = new_test_runtime(&dir, bad_config_path, init_cfg.clone());

        let mut next = init_cfg.clone();
        next.hotkey = "Alt+X".into();
        next.popup_opacity = 0.75;
        assert!(rt.save_full_config(next).is_err());
        assert_eq!(rt.config_snapshot().hotkey, "Ctrl+Q");
        assert_eq!(rt.config_snapshot().popup_opacity, 1.0);

        assert!(
            rt.update_config(|c| c.hotkey = "Alt+Z".into()).is_err(),
            "update_config must propagate save error"
        );
        assert_eq!(rt.config_snapshot().hotkey, "Ctrl+Q");

        let _ = fs::remove_dir_all(&dir);
    }

    /// §6.2 并发回归测试（主断言）：`save_full_config` 与 `update_config` 并发时，
    /// 磁盘反序列化结果必须严格等于内存快照。
    ///
    /// 修复前的 `save_full_config` 是「① 无锁快照 → ② 写盘 → ③ 覆盖内存」三段式，
    /// `update_config` 若完整插进 ②③ 之间，会出现「内存是 next、磁盘是 update_config 的结果」
    /// 的撕裂。修复后两者都把「读 → 改 → 写盘 → 覆盖内存」整段收在同一把锁里，交叉不可能发生。
    ///
    /// 若日后有人为「缩短锁持有时间」把 `save_to` 挪出临界区，本测试会失败。
    #[test]
    fn concurrent_full_save_and_update_never_tear_memory_and_disk() {
        let dir = std::env::temp_dir().join(format!("qt_state_race_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.json");
        let rt = new_test_runtime(&dir, config_path.clone(), AppConfig::default());
        rt.update_config(|c| c.hotkey = "Ctrl+Q".into()).unwrap();

        const ROUNDS: usize = 120;
        let barrier = Arc::new(Barrier::new(2));

        let rt_a = rt.clone();
        let bar_a = barrier.clone();
        let path_a = config_path.clone();
        let saver = std::thread::spawn(move || {
            for i in 0..ROUNDS {
                // next 取自本轮起跑前的快照，刻意不含本轮 update_config 的修改
                let mut next = rt_a.config_snapshot();
                next.theme = if i % 2 == 0 { "dark".into() } else { "light".into() };
                bar_a.wait(); // 同步起跑，最大化交叉概率
                rt_a.save_full_config(next).unwrap();
                bar_a.wait(); // 本轮双方均已返回，此刻无在途操作
                let mem = rt_a.config_snapshot();
                let mut disk = parse_app_config_json(&fs::read_to_string(&path_a).unwrap()).unwrap();
                disk.normalize();
                assert_eq!(
                    mem, disk,
                    "第 {i} 轮内存与磁盘配置撕裂（save_to 是否被移出锁外？）"
                );
            }
        });

        let rt_b = rt.clone();
        let bar_b = barrier.clone();
        let updater = std::thread::spawn(move || {
            for i in 0..ROUNDS {
                bar_b.wait();
                rt_b.update_config(|c| c.popup_opacity = 0.60 + (i as f64) * 0.001)
                    .unwrap();
                bar_b.wait();
            }
        });

        saver.join().unwrap();
        updater.join().unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    /// 附加保险：两个线程并发 `update_config` 修改不同字段时，两边修改都必须保留。
    /// （`update_config` 本身一直持锁读改写，此测试防它日后被改坏。）
    #[test]
    fn concurrent_update_config_preserves_both_field_changes() {
        let dir = std::env::temp_dir().join(format!("qt_state_upd_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let rt = new_test_runtime(&dir, dir.join("config.json"), AppConfig::default());

        const ROUNDS: usize = 120;
        let barrier = Arc::new(Barrier::new(2));

        let rt_a = rt.clone();
        let bar_a = barrier.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                bar_a.wait();
                rt_a.update_config(|c| c.theme = "dark".into()).unwrap();
            }
        });

        let rt_b = rt.clone();
        let bar_b = barrier.clone();
        let b = std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                bar_b.wait();
                rt_b.update_config(|c| c.ui_skin = "capsule".into()).unwrap();
            }
        });

        a.join().unwrap();
        b.join().unwrap();

        let cfg = rt.config_snapshot();
        assert_eq!(cfg.theme, "dark", "并发 update_config 丢失了 theme 修改");
        assert_eq!(cfg.ui_skin, "capsule", "并发 update_config 丢失了 ui_skin 修改");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotkey_suspend_defers_reload_until_resume_with_latest_config() {
        let dir = std::env::temp_dir().join(format!("qt_state_hk_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let rt = new_test_runtime(&dir, dir.join("config.json"), AppConfig::default());
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        rt.set_bridge_cmd_tx(cmd_tx);

        // 进入热键框录制态：下发 SuspendHotkeys，避免自身热键抢占按键
        rt.set_hotkeys_suspended(true);
        assert!(matches!(
            cmd_rx.try_recv().unwrap(),
            BridgeCommand::SuspendHotkeys
        ));

        // 录制态下保存新热键（含 Ctrl++ 与互换），配置应已落盘但不立即重载热键
        let mut next = rt.config_snapshot();
        next.hotkey = "Ctrl++".into();
        next.ocr_hotkey = "Alt+C".into();
        next.ocr_copy_hotkey = "Alt+S".into();
        rt.save_full_config(next).unwrap();
        assert!(
            cmd_rx.try_recv().is_err(),
            "ReloadHotkeys must stay deferred while recording hotkeys"
        );

        // 离开热键框/窗口失焦恢复：立即下发包含最新热键的 ReloadHotkeys
        rt.set_hotkeys_suspended(false);
        match cmd_rx.try_recv().unwrap() {
            BridgeCommand::ReloadHotkeys {
                translate,
                ocr,
                ocr_copy,
                ..
            } => {
                assert_eq!(translate, "Ctrl++");
                assert_eq!(ocr, "Alt+C");
                assert_eq!(ocr_copy, "Alt+S");
            }
            other => panic!("expected ReloadHotkeys on resume, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
