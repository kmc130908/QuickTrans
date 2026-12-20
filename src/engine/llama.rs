use std::collections::VecDeque;
use std::io::Read;
use std::net::TcpListener;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::Mutex as AsyncMutex;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    IDLE_PRIORITY_CLASS, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, SetPriorityClass, TerminateProcess,
};
use windows::core::PWSTR;

use crate::core::logger;
use crate::engine::gguf::validate_gguf_header;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LEASE_DEFAULT_SECS: i64 = 15 * 60;

/// 全局 Windows Job Object：主进程崩溃或被任务管理器强杀时自动清理所有 llama-server 子进程
struct JobObjectHandle(HANDLE);
unsafe impl Send for JobObjectHandle {}
unsafe impl Sync for JobObjectHandle {}

impl Drop for JobObjectHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

static JOB_OBJECT: OnceLock<Option<JobObjectHandle>> = OnceLock::new();

fn global_job_handle() -> Option<HANDLE> {
    JOB_OBJECT
        .get_or_init(|| unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok.is_ok() {
                Some(JobObjectHandle(job))
            } else {
                let _ = CloseHandle(job);
                None
            }
        })
        .as_ref()
        .map(|h| h.0)
}

/// 将外部子进程句柄加入全局 Windows Job Object（主进程退出/崩溃时由 OS 级联终止，防孤儿残留）
pub(crate) fn assign_process_to_global_job(raw_handle: HANDLE) {
    if raw_handle.is_invalid() {
        return;
    }
    if let Some(job) = global_job_handle() {
        unsafe {
            let _ = AssignProcessToJobObject(job, raw_handle);
        }
    }
}

#[derive(Clone, Debug)]
pub struct GpuProbeResult {
    pub ok: bool,
    pub backend: String,
    pub device_name: String,
}

#[derive(Default)]
struct ProcState {
    child: Option<Child>,
    child_gen: u64,
    loaded_model_path: Option<PathBuf>,
    loaded_mmproj_path: Option<PathBuf>,
    loaded_gpu_layers: i32,
    last_error: String,
    logs: VecDeque<String>,
}

/// 本地 llama-server 进程生命周期管理器（严格复刻 C# EngineManager 核心语义与 §6.1 / §6.3 防坑规则）
pub struct LlamaEngineManager {
    base_dir: PathBuf,
    engine_dir: Mutex<PathBuf>,
    http: reqwest::Client,
    load_gate: AsyncMutex<()>,
    state: Arc<Mutex<ProcState>>,
    child_gen: AtomicU64,
    port: AtomicU16,
    loading: AtomicBool,
    ready: AtomicBool,
    last_used_epoch_ms: AtomicI64,
    /// 浮窗是否处于打开状态（打开期间不触发闲置卸载，关闭后才开始计时）
    popup_open: AtomicBool,
    /// 最近一次浮窗关闭时间戳（毫秒），作为闲置卸载计时起点之一
    last_popup_closed_epoch_ms: AtomicI64,
    /// 翻译忙租约并发计数（支持 Popup 与 Alt+T 等并发翻译互不覆盖）
    lease_count: AtomicU32,
    /// 翻译忙租约到期时间戳（毫秒），保护长文本翻译不被闲置定时器误卸载（防回退 §6.3）
    lease_until_epoch_ms: AtomicI64,
    gpu_cache: Mutex<Option<GpuProbeResult>>,
}

/// 翻译忙租约 RAII 守卫：无论正常结束、提前 return、任务取消还是 panic，
/// 离开作用域必定递减租约计数；若计数归零且浮窗已关闭、策略为 `onPopupClose`，立即补触发非阻塞卸载。
pub struct TranslateLeaseGuard {
    engine: Arc<LlamaEngineManager>,
    unload_policy: String,
    prewarm_model: bool,
}

impl Drop for TranslateLeaseGuard {
    fn drop(&mut self) {
        let remaining = self.engine.end_translate_lease_returning_remaining();
        if remaining == 0 {
            self.engine
                .maybe_unload_on_popup_close(&self.unload_policy, self.prewarm_model);
        }
    }
}

/// 异步 `load()` 取消/Drop 安全守卫：无论提前返回还是任务被 drop，都释放 `loading` 并在未就绪时清理残留子进程
struct LoadDropGuard<'a> {
    engine: &'a LlamaEngineManager,
    succeeded: bool,
}

impl Drop for LoadDropGuard<'_> {
    fn drop(&mut self) {
        self.engine.loading.store(false, Ordering::Release);
        if !self.succeeded && !self.engine.ready.load(Ordering::Acquire) {
            self.engine.unload_background();
        }
    }
}

impl LlamaEngineManager {
    pub fn new(base_dir: PathBuf, variant: &str) -> Self {
        let engine_dir = resolve_engine_dir(&base_dir, variant);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .build()
            .unwrap_or_else(|e| {
                logger::log(format!("Failed to build local health http client: {e}"));
                reqwest::Client::new()
            });

        Self {
            base_dir,
            engine_dir: Mutex::new(engine_dir),
            http,
            load_gate: AsyncMutex::new(()),
            state: Arc::new(Mutex::new(ProcState::default())),
            child_gen: AtomicU64::new(0),
            port: AtomicU16::new(8771),
            loading: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            last_used_epoch_ms: AtomicI64::new(now_epoch_ms()),
            popup_open: AtomicBool::new(false),
            last_popup_closed_epoch_ms: AtomicI64::new(now_epoch_ms()),
            lease_count: AtomicU32::new(0),
            lease_until_epoch_ms: AtomicI64::new(0),
            gpu_cache: Mutex::new(None),
        }
    }

    pub fn engine_dir(&self) -> PathBuf {
        self.engine_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_variant(&self, variant: &str) {
        let next = resolve_engine_dir(&self.base_dir, variant);
        *self.engine_dir.lock().unwrap_or_else(|e| e.into_inner()) = next;
        *self.gpu_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn engine_ready(&self) -> bool {
        self.engine_dir().join("llama-server.exe").is_file()
    }

    pub fn has_gpu_backend(&self) -> bool {
        let dir = self.engine_dir();
        dir.join("ggml-vulkan.dll").is_file()
            || dir.join("ggml-cuda.dll").is_file()
            || dir.join("ggml-rocm.dll").is_file()
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        if !self.ready.load(Ordering::Acquire) {
            return false;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = st.child.as_mut() {
            match child.try_wait() {
                Ok(None) => true,
                _ => {
                    self.ready.store(false, Ordering::Release);
                    st.child = None;
                    false
                }
            }
        } else {
            self.ready.store(false, Ordering::Release);
            false
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port.load(Ordering::Acquire))
    }

    /// 返回用于卸载 Toast 的模型类型与名称（区分文本/视觉模型）
    pub fn loaded_model_toast_label(&self) -> (bool, String) {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let is_vision = st.loaded_mmproj_path.is_some();
        let name = st
            .loaded_model_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        (is_vision, name)
    }

    pub fn set_popup_open(&self, open: bool) {
        self.popup_open.store(open, Ordering::Release);
        let now = now_epoch_ms();
        if open {
            self.last_used_epoch_ms.store(now, Ordering::Release);
        } else {
            self.last_popup_closed_epoch_ms.store(now, Ordering::Release);
            self.last_used_epoch_ms.store(now, Ordering::Release);
        }
    }

    pub fn is_popup_open(&self) -> bool {
        self.popup_open.load(Ordering::Acquire)
    }

    pub fn mark_used(&self) {
        self.last_used_epoch_ms
            .store(now_epoch_ms(), Ordering::Release);
    }

    pub fn idle_duration(&self) -> Duration {
        let last_used = self.last_used_epoch_ms.load(Ordering::Acquire);
        let last_closed = self.last_popup_closed_epoch_ms.load(Ordering::Acquire);
        let anchor = last_used.max(last_closed);
        let diff = (now_epoch_ms() - anchor).max(0) as u64;
        Duration::from_millis(diff)
    }

    /// 获取翻译忙租约 RAII 守卫（离开作用域自动释放，计数归零时补检 `onPopupClose`）
    pub fn acquire_translate_lease(
        self: &Arc<Self>,
        duration_secs: i64,
        unload_policy: impl Into<String>,
        prewarm_model: bool,
    ) -> TranslateLeaseGuard {
        self.begin_translate_lease(duration_secs);
        TranslateLeaseGuard {
            engine: self.clone(),
            unload_policy: unload_policy.into(),
            prewarm_model,
        }
    }

    /// 开始一次长翻译忙租约（默认 15 分钟），支持多任务并发计数且到期时间取最大值
    pub fn begin_translate_lease(&self, duration_secs: i64) {
        self.mark_used();
        let secs = if duration_secs <= 0 {
            LEASE_DEFAULT_SECS
        } else {
            duration_secs
        };
        let until = now_epoch_ms() + secs * 1000;
        self.lease_count.fetch_add(1, Ordering::AcqRel);
        self.lease_until_epoch_ms.fetch_max(until, Ordering::AcqRel);
    }

    fn end_translate_lease_returning_remaining(&self) -> u32 {
        let prev = self
            .lease_count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |c| Some(c.saturating_sub(1)))
            .unwrap_or(0);
        let remaining = prev.saturating_sub(1);
        if remaining == 0 {
            self.lease_until_epoch_ms.store(0, Ordering::Release);
        }
        self.mark_used();
        remaining
    }

    #[cfg(test)]
    pub fn end_translate_lease(&self) {
        let _ = self.end_translate_lease_returning_remaining();
    }

    pub fn is_translate_lease_active(&self) -> bool {
        self.lease_count.load(Ordering::Acquire) > 0
            && self.lease_until_epoch_ms.load(Ordering::Acquire) > now_epoch_ms()
    }

    pub fn has_running_child(&self) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ch) = st.child.as_mut() {
            matches!(ch.try_wait(), Ok(None))
        } else {
            false
        }
    }

    /// 浮窗关闭或租约归零后的统一补卸载检查（静默非阻塞释放显存）
    pub fn maybe_unload_on_popup_close(&self, policy: &str, prewarm_model: bool) -> bool {
        if prewarm_model
            || self.is_popup_open()
            || !policy.eq_ignore_ascii_case("onPopupClose")
            || self.is_translate_lease_active()
        {
            return false;
        }
        if self.is_ready() || self.has_running_child() {
            self.unload_background();
            return true;
        }
        false
    }

    /// 是否允许闲置卸载：必须在就绪、未加载中、浮窗已关闭、未开启常驻预热且无活跃翻译租约时才返回 true；
    /// 对 `onPopupClose` 策略同样做兜底回收，防止加载中/租约期关窗漏卸载。
    pub fn should_idle_unload(
        &self,
        policy: &str,
        unload_seconds: i32,
        prewarm_model: bool,
    ) -> bool {
        if prewarm_model
            || self.popup_open.load(Ordering::Acquire)
            || !self.is_ready()
            || self.is_loading()
            || self.is_translate_lease_active()
        {
            return false;
        }
        if policy.eq_ignore_ascii_case("onPopupClose") {
            return true;
        }
        if !policy.eq_ignore_ascii_case("afterMinutes") {
            return false;
        }
        let limit_secs = unload_seconds.clamp(10, 600) as u64;
        self.idle_duration() >= Duration::from_secs(limit_secs)
    }

    /// 清理残留的本目录孤儿 llama-server.exe 进程（启动时调用一次，仅终止归属自身 engine/ 或 engine-cpu/ 的进程）
    pub fn kill_orphan_servers(&self) {
        let allowed = [
            normalize_win_path(&self.base_dir.join("engine").join("llama-server.exe")),
            normalize_win_path(&self.base_dir.join("engine-cpu").join("llama-server.exe")),
        ];
        let my_pid = std::process::id();

        let mut pids = vec![0u32; 2048];
        let mut bytes_returned = 0u32;
        let ok = unsafe {
            EnumProcesses(
                pids.as_mut_ptr(),
                (pids.len() * std::mem::size_of::<u32>()) as u32,
                &mut bytes_returned,
            )
            .is_ok()
        };
        if !ok {
            return;
        }
        let count = (bytes_returned as usize) / std::mem::size_of::<u32>();
        for &pid in &pids[..count.min(pids.len())] {
            if pid == 0 || pid == my_pid {
                continue;
            }
            unsafe {
                let Ok(handle) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    false,
                    pid,
                ) else {
                    continue;
                };
                let mut buf = vec![0u16; 1024];
                let mut len = buf.len() as u32;
                let matched = if QueryFullProcessImageNameW(
                    handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
                    && len > 0
                {
                    let proc_path = String::from_utf16_lossy(&buf[..len as usize]);
                    let norm = normalize_win_path(Path::new(&proc_path));
                    allowed.iter().any(|target| target == &norm)
                } else {
                    false
                };

                if matched {
                    logger::log(format!("Terminating own orphan llama-server.exe (pid={pid})"));
                    let _ = TerminateProcess(handle, 1);
                }
                let _ = CloseHandle(handle);
            }
        }
    }

    /// 探测可用 GPU 设备（带缓存与 4 秒超时，避免卡死）
    pub fn probe_gpu(&self) -> GpuProbeResult {
        if let Some(cached) = self
            .gpu_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return cached;
        }
        let dir = self.engine_dir();
        let backend = if dir.join("ggml-vulkan.dll").is_file() {
            "Vulkan"
        } else if dir.join("ggml-cuda.dll").is_file() {
            "CUDA"
        } else if dir.join("ggml-rocm.dll").is_file() {
            "ROCm"
        } else {
            let res = GpuProbeResult {
                ok: false,
                backend: "CPU".into(),
                device_name: "无 GPU 后端".into(),
            };
            *self.gpu_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(res.clone());
            return res;
        };

        let server = dir.join("llama-server.exe");
        let spawn_res = Command::new(&server)
            .arg("--list-devices")
            .current_dir(&dir)
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();

        let res = match spawn_res {
            Ok(mut child) => {
                let out_reader = child.stdout.take().map(|mut s| {
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = s.read_to_end(&mut buf);
                        String::from_utf8_lossy(&buf).into_owned()
                    })
                });
                let err_reader = child.stderr.take().map(|mut s| {
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = s.read_to_end(&mut buf);
                        String::from_utf8_lossy(&buf).into_owned()
                    })
                });

                let deadline = Instant::now() + Duration::from_secs(4);
                let mut timed_out = false;
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) => {
                            if Instant::now() >= deadline {
                                timed_out = true;
                                logger::log("probe_gpu timed out after 4s; killing llama-server");
                                let _ = child.kill();
                                wait_child_bounded(&mut child, Duration::from_secs(1));
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => break,
                    }
                }

                if timed_out {
                    GpuProbeResult {
                        ok: false,
                        backend: backend.into(),
                        device_name: "探测超时".into(),
                    }
                } else {
                    let stdout = out_reader
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    let stderr = err_reader
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    let text = format!("{stdout}\n{stderr}");
                    let device = parse_gpu_device_line(&text);
                    GpuProbeResult {
                        ok: !device.is_empty(),
                        backend: backend.into(),
                        device_name: if device.is_empty() {
                            format!("{backend} 未检测到可用 GPU")
                        } else {
                            device
                        },
                    }
                }
            }
            Err(e) => {
                logger::log(format!("probe_gpu spawn failed: {e}"));
                GpuProbeResult {
                    ok: false,
                    backend: backend.into(),
                    device_name: "探测失败".into(),
                }
            }
        };

        *self.gpu_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(res.clone());
        res
    }

    /// 加载指定模型（可选 --mmproj）：串行化加载，已就绪同模型直接复用（§6.1）
    pub async fn load(
        &self,
        gguf_path: &Path,
        gpu_layers: i32,
        ctx: i32,
        mmproj_path: Option<&Path>,
    ) -> Result<String, String> {
        if !self.engine_ready() {
            return Err("引擎文件缺失，engine 目录下找不到 llama-server.exe".into());
        }
        validate_gguf_header(gguf_path)?;
        if let Some(mm) = mmproj_path {
            validate_gguf_header(mm).map_err(|e| format!("mmproj 视觉投影文件无效：{e}"))?;
        }

        let _guard = self.load_gate.lock().await;
        if self.is_ready() {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let same_model = st
                .loaded_model_path
                .as_ref()
                .is_some_and(|p| eq_path(p, gguf_path));
            let same_mm = match (st.loaded_mmproj_path.as_deref(), mmproj_path) {
                (None, None) => true,
                (Some(a), Some(b)) => eq_path(a, b),
                _ => false,
            };
            if same_model && same_mm && st.loaded_gpu_layers == gpu_layers {
                self.mark_used();
                return Ok("已加载".into());
            }
        }

        self.unload();
        self.loading.store(true, Ordering::Release);
        let mut load_guard = LoadDropGuard {
            engine: self,
            succeeded: false,
        };
        self.mark_used();

        let mut use_extra = true;
        

        loop {
            let mut final_err = String::from("端口持续被占用，请稍后重试");
            let mut retry_outer = false;

            for attempt in 0..4 {
                match self
                    .launch_and_wait(gguf_path, gpu_layers, ctx, use_extra, mmproj_path)
                    .await
                {
                    Ok(msg) => {
                        load_guard.succeeded = true;
                        return Ok(msg);
                    }
                    Err(err) => {
                        if use_extra && is_unknown_arg(&err) {
                            use_extra = false;
                            retry_outer = true;
                            break;
                        }
                        if attempt < 3 && is_port_in_use(&err) {
                            let cur = self.port.load(Ordering::Acquire);
                            self.port.store(cur.saturating_add(1), Ordering::Release);
                            continue;
                        }
                        final_err = err;
                        break;
                    }
                }
            }
            if !retry_outer {
                break Err(final_err);
            }
        }
    }

    async fn launch_and_wait(
        &self,
        gguf_path: &Path,
        gpu_layers: i32,
        ctx: i32,
        use_extra: bool,
        mmproj_path: Option<&Path>,
    ) -> Result<String, String> {
        let port = find_free_port(self.port.load(Ordering::Acquire));
        self.port.store(port, Ordering::Release);

        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).max(1))
            .unwrap_or(2);

        let engine_dir = self.engine_dir();
        let exe = engine_dir.join("llama-server.exe");

        let mut cmd = Command::new(&exe);
        cmd.current_dir(&engine_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .env("LLAMA_SERVER_PRIORITY_LOW", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "-m",
                &gguf_path.to_string_lossy(),
                "--port",
                &port.to_string(),
                "-ngl",
                &gpu_layers.to_string(),
                "-c",
                &ctx.to_string(),
                "--host",
                "127.0.0.1",
                "-t",
                &threads.to_string(),
                "--no-webui",
                "--reasoning",
                "off",
            ]);

        if let Some(mm) = mmproj_path {
            cmd.args(["--mmproj", &mm.to_string_lossy()]);
        }
        if use_extra {
            cmd.args(["-np", "1", "--cache-ram", "0"]);
            if mmproj_path.is_some() {
                cmd.args(["--reasoning-budget", "0"]);
            }
            if gpu_layers > 0 {
                cmd.args(["-sm", "none"]);
            } else {
                cmd.args(["-dev", "none"]);
                if mmproj_path.is_some() {
                    cmd.arg("--no-mmproj-offload");
                }
            }
        }

        if let Ok(cur_path) = std::env::var("PATH") {
            cmd.env("PATH", format!("{};{cur_path}", engine_dir.display()));
        }

        let mut child = cmd.spawn().map_err(|e| format!("启动失败：{e}"))?;

        // 降低推理进程优先级至 Idle 并绑定 Windows Job Object（防孤儿进程）
        let raw_handle = HANDLE(child.as_raw_handle() as *mut _);
        unsafe {
            let _ = SetPriorityClass(raw_handle, IDLE_PRIORITY_CLASS);
        }
        assign_process_to_global_job(raw_handle);

        // 后台线程持续吸收 stdout/stderr，防止管道写满阻塞 llama-server
        if let Some(stdout) = child.stdout.take() {
            spawn_log_drainer(stdout, self.state.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            spawn_log_drainer(stderr, self.state.clone());
        }

        let my_child_gen = self.child_gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.logs.clear();
            st.child = Some(child);
            st.child_gen = my_child_gen;
            st.loaded_model_path = Some(gguf_path.to_path_buf());
            st.loaded_mmproj_path = mmproj_path.map(Path::to_path_buf);
            st.loaded_gpu_layers = gpu_layers;
        }

        // 轮询 /health 最长 60s（240 * 250ms）
        for _ in 0..240 {
            tokio::time::sleep(Duration::from_millis(250)).await;

            let exited = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.child_gen != my_child_gen {
                    return Err("加载被中断".into());
                }
                match st.child.as_mut() {
                    None => return Err("加载被中断".into()),
                    Some(ch) => matches!(ch.try_wait(), Ok(Some(_))),
                }
            };

            if exited {
                let tail = self.log_tail(600);
                let msg = if is_exotic_quant(gguf_path) {
                    "这个模型用的是腾讯 AngelSlim 极限量化内核，通用 llama.cpp 加载不了，请换用 Q4_K_M 版本。".into()
                } else {
                    format!("引擎异常退出：{tail}")
                };
                self.unload();
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_error = msg.clone();
                return Err(msg);
            }

            if self.health_ok().await {
                if self.try_mark_ready_if_current(my_child_gen) {
                    return Ok("加载完成".into());
                }
                return Err("加载被中断".into());
            }
        }

        self.unload();
        let err = "加载超时".to_string();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_error = err.clone();
        Err(err)
    }

    async fn health_ok(&self) -> bool {
        let url = format!("{}/health", self.base_url());
        match self.http.get(url).send().await {
            Ok(resp) if resp.status().is_success() => resp
                .text()
                .await
                .map(|t| t.to_ascii_lowercase().contains("ok"))
                .unwrap_or(false),
            _ => false,
        }
    }

    /// 立刻卸载当前运行中的 llama-server（带 3 秒等待上限，防止无界阻塞）
    pub fn unload(&self) {
        if let Some(mut ch) = self.take_running_child() {
            let _ = ch.kill();
            if !wait_child_bounded(&mut ch, Duration::from_secs(3)) {
                logger::log("llama-server did not exit within 3s after kill; reaping in background");
                std::thread::spawn(move || {
                    let _ = ch.wait();
                });
            }
        }
    }

    /// 非阻塞卸载：立即清空就绪状态与句柄并在后台线程终止进程（供 UI 线程秒切/关窗/定时卸载调用）
    pub fn unload_background(&self) {
        if let Some(mut ch) = self.take_running_child() {
            std::thread::spawn(move || {
                let _ = ch.kill();
                if !wait_child_bounded(&mut ch, Duration::from_secs(3)) {
                    let _ = ch.wait();
                }
            });
        }
    }

    /// 在锁内复查当前子进程是否仍为 `expected_gen` 且存活，避免并发 `unload` 后误标为就绪
    fn try_mark_ready_if_current(&self, expected_gen: u64) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.child_gen != expected_gen {
            return false;
        }
        let alive = match st.child.as_mut() {
            Some(ch) => matches!(ch.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            st.child = None;
            st.child_gen = 0;
            self.ready.store(false, Ordering::Release);
            return false;
        }
        self.ready.store(true, Ordering::Release);
        self.mark_used();
        true
    }

    fn take_running_child(&self) -> Option<Child> {
        self.ready.store(false, Ordering::Release);
        self.child_gen.fetch_add(1, Ordering::AcqRel);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.child_gen = 0;
        st.loaded_model_path = None;
        st.loaded_mmproj_path = None;
        st.loaded_gpu_layers = 0;
        st.child.take()
    }

    pub fn log_tail(&self, max_chars: usize) -> String {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let joined: String = st.logs.iter().cloned().collect::<Vec<_>>().join("\n");
        let count = joined.chars().count();
        if count <= max_chars {
            joined
        } else {
            joined.chars().skip(count - max_chars).collect()
        }
    }
}

impl Drop for LlamaEngineManager {
    fn drop(&mut self) {
        self.unload();
    }
}

fn wait_child_bounded(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return true,
        }
    }
}

fn normalize_win_path(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn resolve_engine_dir(base_dir: &Path, variant: &str) -> PathBuf {
    if variant.eq_ignore_ascii_case("cpu") {
        let cpu = base_dir.join("engine-cpu");
        if cpu.is_dir() {
            return cpu;
        }
    }
    base_dir.join("engine")
}

fn find_free_port(start: u16) -> u16 {
    let base = if start < 1024 { 8771 } else { start };
    for offset in 0..64u16 {
        let candidate = base.saturating_add(offset);
        if TcpListener::bind(("127.0.0.1", candidate)).is_ok() {
            return candidate;
        }
    }
    8771
}

fn spawn_log_drainer<R: std::io::Read + Send + 'static>(reader: R, state: Arc<Mutex<ProcState>>) {
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        let br = BufReader::new(reader);
        for line in br.lines().map_while(Result::ok) {
            if let Ok(mut st) = state.lock() {
                if st.logs.len() >= 120 {
                    st.logs.pop_front();
                }
                st.logs.push_back(line);
            }
        }
    });
}

fn eq_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn is_unknown_arg(msg: &str) -> bool {
    let lo = msg.to_ascii_lowercase();
    lo.contains("invalid argument")
        || lo.contains("unknown argument")
        || lo.contains("unrecognized")
}

fn is_port_in_use(msg: &str) -> bool {
    let lo = msg.to_ascii_lowercase();
    lo.contains("address already in use") || lo.contains("address in use")
}

fn is_exotic_quant(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    name.contains("fp8") && name.contains("angelslim")
}

fn parse_gpu_device_line(text: &str) -> String {
    // 优先提取 `llama-server --list-devices` 的正式设备行（含型号与可用显存，例如
    // `Vulkan0: NVIDIA GeForce RTX 4060 Laptop GPU (8188 MiB, 7300 MiB free)`），
    // 避免误匹配 `ggml_vulkan: Found 1 Vulkan devices:` 等诊断日志头。
    let preferred = text.lines().map(str::trim).find(|l| {
        let lo = l.to_ascii_lowercase();
        !lo.starts_with("ggml_")
            && (lo.starts_with("vulkan")
                || lo.starts_with("cuda")
                || lo.starts_with("rocm")
                || lo.starts_with("hip"))
            && l.contains(':')
    });
    if let Some(line) = preferred {
        return line.to_string();
    }
    text.lines()
        .map(str::trim)
        .find(|l| {
            let lo = l.to_ascii_lowercase();
            !lo.starts_with("ggml_")
                && (lo.contains("vulkan")
                    || lo.contains("cuda")
                    || lo.contains("rocm")
                    || lo.contains("hip")
                    || lo.contains("gpu"))
        })
        .map(str::to_string)
        .unwrap_or_default()
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_port_and_lease_guard_work() {
        let port = find_free_port(18771);
        assert!(port >= 18771);

        let mgr = LlamaEngineManager::new(std::env::temp_dir(), "gpu");
        assert!(!mgr.is_translate_lease_active());
        mgr.begin_translate_lease(30);
        mgr.begin_translate_lease(60);
        assert!(mgr.is_translate_lease_active());
        assert!(!mgr.should_idle_unload("afterMinutes", 30, false));
        mgr.end_translate_lease();
        assert!(mgr.is_translate_lease_active());
        mgr.end_translate_lease();
        assert!(!mgr.is_translate_lease_active());
    }

    #[test]
    fn parse_gpu_device_line_prefers_device_with_vram() {
        let sample = "\
ggml_vulkan: Found 1 Vulkan devices:\n\
ggml_vulkan: 0 = NVIDIA GeForce RTX 4060 Laptop GPU (NVIDIA) | uma: 0\n\
Available devices:\n\
  Vulkan0: NVIDIA GeForce RTX 4060 Laptop GPU (8188 MiB, 7300 MiB free)\n";
        assert_eq!(
            parse_gpu_device_line(sample),
            "Vulkan0: NVIDIA GeForce RTX 4060 Laptop GPU (8188 MiB, 7300 MiB free)"
        );
    }

    fn spawn_dummy_child() -> Child {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "ping -n 10 127.0.0.1 >nul"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn().expect("spawn dummy cmd child");
        assign_process_to_global_job(HANDLE(child.as_raw_handle() as *mut _));
        child
    }

    fn install_dummy_ready(mgr: &LlamaEngineManager) -> u64 {
        let child = spawn_dummy_child();
        let g = mgr.child_gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut st = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
            st.child = Some(child);
            st.child_gen = g;
        }
        mgr.ready.store(true, Ordering::Release);
        g
    }

    #[test]
    fn lease_raii_drop_releases_on_normal_panic_cancel_and_unloads_on_popup_close() {
        let mgr = Arc::new(LlamaEngineManager::new(std::env::temp_dir(), "gpu"));

        // 1. 正常释放：租约期内关浮窗不误杀，租约 Drop 归零立即补卸
        install_dummy_ready(&mgr);
        mgr.set_popup_open(true);
        let lease = mgr.acquire_translate_lease(60, "onPopupClose", false);
        mgr.set_popup_open(false);
        assert!(!mgr.maybe_unload_on_popup_close("onPopupClose", false));
        assert!(mgr.is_ready());
        drop(lease);
        assert!(!mgr.is_translate_lease_active());
        assert!(!mgr.is_ready(), "dropping last lease must unload onPopupClose");

        // 2. panic 退栈同样释放租约并补卸
        install_dummy_ready(&mgr);
        mgr.set_popup_open(false);
        let mgr_panic = mgr.clone();
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _lease = mgr_panic.acquire_translate_lease(60, "onPopupClose", false);
            assert!(mgr_panic.is_translate_lease_active());
            panic!("simulated translation panic");
        }));
        assert!(panic_res.is_err());
        assert!(!mgr.is_translate_lease_active());
        assert!(!mgr.is_ready(), "panic unwind must release lease and unload");

        // 3. Tokio 任务被 abort 取消时，Drop 守卫自动释放租约并补卸
        install_dummy_ready(&mgr);
        mgr.set_popup_open(false);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mgr_cancel = mgr.clone();
        let mgr_check = mgr.clone();
        rt.block_on(async move {
            let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
            let handle = tokio::spawn(async move {
                let _lease = mgr_cancel.acquire_translate_lease(60, "onPopupClose", false);
                let _ = ready_tx.send(());
                std::future::pending::<()>().await;
            });
            ready_rx.await.unwrap();
            assert!(mgr_check.is_translate_lease_active());
            handle.abort();
            let _ = handle.await;
            assert!(!mgr_check.is_translate_lease_active());
            assert!(!mgr_check.is_ready(), "aborted task must drop lease and unload");
        });

        // 4. should_idle_unload 对 onPopupClose 兜底回收
        install_dummy_ready(&mgr);
        mgr.set_popup_open(false);
        assert!(mgr.should_idle_unload("onPopupClose", 30, false));
        assert!(!mgr.should_idle_unload("onPopupClose", 30, true));
        mgr.unload();
    }

    #[test]
    fn launch_and_wait_concurrent_unload_prevents_stale_ready_mark() {
        let mgr = LlamaEngineManager::new(std::env::temp_dir(), "gpu");
        let child = spawn_dummy_child();
        let g1 = mgr.child_gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut st = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
            st.child = Some(child);
            st.child_gen = g1;
        }
        // 模拟 health_ok().await 期间并发调用 unload()
        mgr.unload();
        assert!(!mgr.try_mark_ready_if_current(g1));
        assert!(!mgr.is_ready());

        // 正常代次匹配且存活时允许标记就绪
        let child2 = spawn_dummy_child();
        let g2 = mgr.child_gen.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut st = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
            st.child = Some(child2);
            st.child_gen = g2;
        }
        assert!(mgr.try_mark_ready_if_current(g2));
        assert!(mgr.is_ready());
        mgr.unload();
    }
}
