use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_channel::Sender;
use gpui_kit::Global;

use crate::core::config::AppConfig;
use crate::core::downloader::DownloadQueueService;
use crate::core::{i18n, logger, updater};
use crate::engine::gguf::{self, ModelInfo};
use crate::engine::llama::LlamaEngineManager;
use crate::engine::ocr_worker;
use crate::styles::{AppStyleState, StylePreset};
use crate::win_bridge::{BridgeCommand, NativeEvent, TrayMenuSnapshot};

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
        }))
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn update_config(&self, mutate: impl FnOnce(&mut AppConfig)) -> AppConfig {
        let mut cfg = self.config.lock().unwrap_or_else(|e| e.into_inner());
        mutate(&mut cfg);
        cfg.normalize();
        let _ = cfg.save_to(&self.config_path);
        let snap = cfg.clone();
        drop(cfg);
        i18n::apply(&snap.ui_language);
        self.engine.set_variant(&snap.engine_variant);
        self.refresh_tray();
        snap
    }

    pub fn save_full_config(&self, mut next: AppConfig) -> AppConfig {
        next.normalize();
        let prev = self.config_snapshot();
        let engine_or_mode_changed = !prev.local_work_mode.eq_ignore_ascii_case(&next.local_work_mode)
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

        let _ = next.save_to(&self.config_path);
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
        if next.history_max_items < prev.history_max_items {
            crate::core::history::trim_to_limit(
                &self.history_path,
                &self.ocr_history_path,
                next.history_max_items.max(1) as usize,
            );
        }
        if lang_changed {
            i18n::apply(&next.ui_language);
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
        next
    }

    pub fn build_tray_snapshot(&self) -> TrayMenuSnapshot {
        let cfg = self.config_snapshot();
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
        let is_local = !cfg.engine.eq_ignore_ascii_case("api");
        let is_vision = cfg.is_vision_work_mode();
        let vision_takeover = is_local
            && is_vision
            && gguf::resolve_selected_model(&self.base_dir, &cfg)
                .is_some_and(|m| m.has_vision());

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
        let snap = self.build_tray_snapshot();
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

    pub fn apply_hotkeys_from_config(&self, cfg: &AppConfig) {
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
    pub fn switch_model_instant(&self, model_name: &str, is_vision: bool) {
        self.engine.unload_background();
        if is_vision {
            let rt_handle = self.tokio.handle().clone();
            rt_handle.spawn(async {
                ocr_worker::shutdown_worker().await;
            });
        }
        self.update_config(|c| {
            c.engine = "local".into();
            if is_vision {
                c.local_work_mode = "vision".into();
                c.selected_vision_model = model_name.to_string();
            } else {
                c.local_work_mode = "text_ocr".into();
                c.selected_model = model_name.to_string();
            }
        });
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
            self.update_config(|c| {
                if is_vision {
                    c.selected_vision_model = resolved_name;
                } else {
                    c.selected_model = resolved_name;
                }
            });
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
            self.engine.unload();
            if cfg.model_unload_toast_enabled {
                let dark = Self::style_from_config(&cfg).dark;
                let msg = format_unload_toast(is_vision, &model_name, false);
                crate::platform::toast::show_toast(msg, cfg.model_unload_toast_seconds, dark);
            }
        }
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
