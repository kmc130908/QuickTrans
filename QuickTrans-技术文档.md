# QuickTrans 技术文档（v3.1.0 Rust + GPUI 原生架构）

> 最后更新：2026-12-15 ｜ 适用版本：3.1.0 ｜ 作者：kmc130908
> 源码：`D:\QuickTrans-Dev\rust-gpui` ｜ 安装目录：`D:\QuickTrans` ｜ 公开仓库：https://github.com/kmc130908/QuickTrans
> 历史变更见 `CHANGELOG.md`；用户说明见 `README.md`。v3.1.0 在 v3.0.0 Rust + GPUI 原生架构基础上，以纯 Rust `ort` 内置离线 OCR 工作进程彻底移除 `.NET 8` 依赖，并新增冻结桌面截屏与 3 秒延时截图翻译、多浮窗与去重高亮、几何遮挡失焦关闭、微信 `Esc` 防穿透、全屏永久放行白名单联动、隐藏原文框纯译文模式、润色/解释可开关与模型能力识别，以及设置页即时自动保存胶囊与一键撤销。

---

## 0. 架构速览与核心特性

- **技术栈**：Rust 2024 + `gpui-kit` 0.13（Direct3D 11 / DirectComposition 硬件加速）+ `ort` 2.0（动态加载 `onnxruntime.dll` 离线 PP-OCR）+ `tokio` + `reqwest` (`rustls-tls`) + `windows` 0.61 Win32/WinRT/COM 原生绑定 + `tray-icon`。
- **零 .NET 运行时部署**：`cargo build --release` 产出原生 `QuickTrans.exe`（`opt-level = "s"` + `lto = "thin"` + `strip = "symbols"`），离线 OCR 由 `QuickTrans.exe --ocr-worker` 子进程动态加载 `onnxruntime.dll` 完成，彻底摆脱 `.NET 8` 依赖；版本号统一取自 `Cargo.toml`（`3.1.0`，纯数字 SemVer，兼容旧版 C# `Version.TryParse` 无缝在线升级）。
- **单进程多窗口 + 闲置内存回收**：主进程按需创建/销毁 GPUI 窗口（翻译浮窗、设置中心、历史记录、组件下载中心、首次引导、GPUI 自绘托盘菜单），所有窗口关闭后按配置延迟（默认 60 秒，支持立即/10s/30s/1m/5m）自动执行 `SetProcessWorkingSetSizeEx` 回收工作集内存，待机工作集可回落至 1 MB 以下。
- **本地推理与多模态调度**：
  - 内置 `llama-server` 生命周期管理（绑定 Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 防孤儿进程），支持 Vulkan GPU 自动加速（NVIDIA / AMD / Intel）与 CPU 兜底；`probe_gpu()` 带 4 秒超时与设备行解析（型号 + 可用显存）。
  - 三目录隔离：`text-models\`（9 款推荐纯文本模型）、`vision-models\`（11 款 `.gguf + mmproj` 视觉一体模型）、`ocr-models\`（9 款纯 CPU 离线 PP-OCRv5/v6 模型，由内置 `QuickTrans.exe --ocr-worker` + `ort` 托管）。
  - 支持「纯文本 + OCR」与「视觉一体」双工作模式切换、模型秒切（延迟按需加载）与两种模式各自独立的卸载策略（常驻 / 关浮窗即卸载 / 闲置定时卸载）及翻译忙租约保护。
- **GPUI 自绘托盘菜单**：移除 Win32 `TrackPopupMenuEx` / `muda`，右键托盘时弹出无边框透明 GPUI 窗口（剥离 `WS_CAPTION`/`WS_THICKFRAME` + `WS_POPUP` + `WS_EX_TOOLWINDOW` + `DWMNCRP_DISABLED`），自动检测鼠标所在屏幕工作区与 DPI 避让任务栏与边缘，跟随当前皮肤（Win11 Fluent / Shadcn 现代 / 柔雾胶囊）、深浅主题与浮窗透明度，失焦 / `Esc` / 点击即销毁。
- **交互与动效引擎**：内置 Chromium 风格 `SmoothScroll` 物理阻尼惯性滚动与高刷 VSync 同步；翻译浮窗支持多浮窗（`pin_to_multi` / `auto_multi`）与去重高亮、隐藏原文框纯译文模式、润色/解释可开关与模型能力自动识别、几何遮挡失焦关闭、微信 `Esc` 防穿透、智能置顶让位、`WS_EX_NOACTIVATE` + IME 分离不抢焦点、真透明分层不透明度；截屏框选支持冻结桌面画面与 3 秒延时截图翻译；设置页采用即时自动保存胶囊反馈与一键撤销本次会话修改。
- **安全与隐私**：API Key（顶层 `api_key` 及 `api_profiles` 内全部密钥）在写入 `config.json` 时使用 Windows DPAPI（`CryptProtectData` / `CryptUnprotectData`）加密为 `dpapi:<base64>`；读取时自动解密到内存，向下兼容旧版明文并在下次保存时自动升级；换机或重装解密失败时仅置空对应密钥并记日志，不崩溃、不重置其余配置。
- **语音朗读与历史管理**：同时枚举 WinRT OneCore 与 SAPI5 COM（`ISpObjectTokenCategory::EnumTokens`）+ 注册表兜底，完整识别 `NaturalVoiceSAPIAdapter` 桥接的 Win11 离线自然语音；支持「仅显示自然语音」过滤（无自然语音时自动回退）、去噪短名 + 原始全名 tooltip、实时刷新列表、中英混排 SSML；翻译历史与 OCR 历史共享可配置保留上限（50 / 100 / 200 / 500 / 1000 条），调低保存时自动裁切。

---

## 1. 模块索引（`D:\QuickTrans-Dev\rust-gpui\src\`）

| 模块路径 | 行数 | 职责说明 |
|---|---:|---|
| `main.rs` | 1230 | 单实例互斥量、CLI 启动参数解析、GPUI `WindowRegistry` 窗口管理、空闲内存回收与 `NativeEvent` 事件总线 |
| `state.rs` | 469 | `AppRuntime` 全局运行时：配置快照/原子保存、引擎按需加载与秒切、闲置卸载轮询、托盘菜单快照构建 |
| `styles.rs` | 266 | 3 套皮肤（`Win11Fluent` / `ShadcnCompact` / `SoftCapsule`）× 深浅色 `Palette`、全局字体缩放与 GPUI 主题同步 |
| `win_bridge.rs` | 2097 | 独立 Win32 后台桥接线程：托盘图标与点击事件、4 组全局热键、双击 `Ctrl+C` 监听、全局 `Esc` 钩子、多屏混合 DPI 浮窗/托盘菜单定位、Z-order 置顶让位、DWM 圆角与自定义图标生成 |
| `core/config.rs` | 1142 | `AppConfig`（100% 兼容 C# PascalCase JSON）、Windows DPAPI 密钥加解密、显式 `null` 清理、损坏 `.bad` 备份、`MoveFileExW` 原子替换 |
| `core/manifest.rs` | 1106 | 内置组件清单：纯文本 9 款、视觉一体 11 款、离线 OCR 9 款、OCR 引擎包，均配双镜像与 SHA-256 |
| `core/downloader.rs` | 782 | 异步后台下载队列：断点续传（`.part`）、暂停/取消清理、SHA-256 校验、Zip Slip 安全解压 |
| `core/updater.rs` | 597 | `version.json` 双源拉取、SemVer 比较、压缩包下载/校验与原地替换重启脚本 |
| `core/history.rs` | 510 | `history.json` / `ocr_history.json` 读写、跨进程命名互斥量、可配置上限与 `trim_to_limit` 自动裁切 |
| `core/i18n.rs` | 406 | 5 国语言表（`zh-CN` / `zh-TW` / `en` / `ja` / `ko`）加载、模板格式化、默认/反向目标语言联动 |
| `core/logger.rs` | 115 | `quicktrans.log` 带时间戳日志写入与超限自动轮转 |
| `engine/translator.rs` | 2042 | Prompt 模板（含 Sakura/PLaMo/词典/润色/解释）、本地与视觉多模态 SSE 流式翻译、`<think>` 过滤、重复熔断、OpenAI/百度/有道/谷歌接口 |
| `engine/gguf.rs` | 1064 | 高速 GGUF 头部解析、`text-models\`/`vision-models\` 扫描、`mmproj` 自动配对与常见模型目录自动发现 |
| `engine/llama.rs` | 901 | `llama-server` 进程池与 Job Object 托管、Vulkan/CUDA/ROCm/CPU 探测与 VRAM 行解析、忙租约与闲置卸载 |
| `engine/ocr_runtime.rs` | — | 纯 Rust `ort` 动态加载 `onnxruntime.dll` 实现 PP-OCRv5/v6（Det/Cls/Rec）本地推理与 `--ocr-worker` 入口 |
| `engine/ocr_worker.rs` | — | 离线 OCR 命名管道客户端（拉起 `QuickTrans.exe --ocr-worker`）、`ocr-models\` 扫描与闲置自动退出 |
| `engine/ocr.rs` | 321 | WinRT 系统 OCR + 离线 PP-OCR 策略调度（`system`/`smart`/`offline`）、大图降采样与行文本清洗 |
| `platform/speech.rs` | 907 | WinRT OneCore + SAPI5 COM 动态语音枚举与播放、自然语音识别/短名格式化、中英混排 SSML 与 8 秒起播超时 |
| `platform/toast.rs` | 484 | 原生 Win32 分层胶囊 Toast（鼠标穿透、零常驻、同类型刷新、最多 2 条垂直堆叠） |
| `platform/grabber.rs` | 369 | UIA 800ms 优先取词 + 剪贴板降级、选区矩形获取、替换粘贴 |
| `platform/screen_selector.rs` | 364 | 跨多屏物理像素框选截图器与光标恢复 |
| `platform/dnd.rs` | 355 | 全屏游戏/视频识别、前景进程黑名单与运行中桌面应用枚举 |
| `platform/clipboard.rs` | 284 | 原生 Win32 剪贴板重试读写、双击 `Ctrl+C` 防误触抑制 |
| `platform/hotkey.rs` | 205 | 热键解析、常见快捷键冲突标签与零常驻系统占用实时探测 |
| `platform/autostart.rs` | 140 | `HKCU\...\Run` 开机自启同步与 `--autostart` 检测 |
| `ui/popup.rs` | 2064 | 翻译浮窗（划词/手动/OCR/视觉直译）、词典/翻译/润色/解释切换、双击编辑重译、朗读、钉住、自动/定时关闭守卫与外观实时预览窗 |
| `ui/components.rs` | 1188 | 非模态组件与模型下载中心（分类标签、精度聚合下拉、搜索/排序、实时进度与队列） |
| `ui/tray_menu.rs` | 781 | GPUI 轻量自绘托盘右键菜单与平滑展开二级子菜单 |
| `ui/history.rs` | 606 | 翻译历史 / OCR 历史双标签窗：实时 revision 自动刷新、关键词搜索、复制与清空 |
| `ui/motion.rs` | 416 | Chromium 风格 `SmoothScroll` 惯性平滑滚动、缓动曲线与物理像素对齐 |
| `ui/welcome.rs` | 342 | 4 页首次使用引导（顶部/底部固定、中间区防溢出可滚、第 4 页动态 GPU 硬件探测卡片） |
| `ui/settings/mod.rs` | 1715 | 6 分页设置中心宿主、草稿快照/取消回滚、异步模型/音色/进程加载、底部胶囊 Toast |
| `ui/settings/widgets.rs` | 989 | 通用设置行、带 `?` tooltip 标签、滑块+数值输入框双向绑定、可自定义菜单宽度的 `Select` 与选项 tooltip |
| `ui/settings/general.rs` | 635 | 常规与热键页：翻译渠道、界面语言、4 组热键冲突检测、快捷语种、取词、历史上限与免打扰黑名单 |
| `ui/settings/appearance.rs` | 541 | 外观与浮窗页：3 套皮肤、深浅主题、透明度/字号/浮窗尺寸、4+1 托盘图标自定义与实时浮窗预览 |
| `ui/settings/api.rs` | 536 | 在线接口页：多配置管理、连通性测试、常见 OpenAI 兼容接口点击复制与一键填入、DPAPI 加密提示 |
| `ui/settings/ocr_tts.rs` | 491 | OCR 与朗读页：OCR 策略/模型列表（含打开目录）、语速/语种/加宽音色栏、仅自然语音开关、刷新语音与讲述人设置入口 |
| `ui/settings/engine.rs` | 461 | 模型与引擎页：工作模式切换、显卡探测底部胶囊 Toast、卸载策略、文本/视觉模型列表（含打开目录与自动发现） |
| `ui/settings/about.rs` | 304 | 关于与更新页：可点击复制的版本号与配置目录、在线检查/下载/重启更新、引导与历史入口 |

---

## 2. 构建、测试与发版命令

```powershell
# 开发检查与 48 项单元测试（含 5 国 i18n 键全量审计、DPAPI 加密、历史裁切、GPU 解析等）
cd D:\QuickTrans-Dev\rust-gpui
cargo check
cargo test

# 编译正式版单文件（产出 target\release\QuickTrans.exe）
cargo build --release

# 打包安装包（Inno Setup 6，直接读取 rust-gpui\target\release\QuickTrans.exe）
& "C:\Users\20330\AppData\Local\Programs\Inno Setup 6\ISCC.exe" "D:\QuickTrans-Dev\installer-vulkan-lite.iss"
```

发版顺序：升 `rust-gpui/Cargo.toml` 与 `installer-vulkan-lite.iss` 版本号 → `cargo test` & `cargo build --release` → 打包 `QuickTrans-<ver>-win-x64.zip` + `QuickTrans-Setup-<ver>.exe` → 推源码 → `gh release create v<ver> -R kmc130908/QuickTrans` 上传资产 → 更新 `version.json` 并推送 → purge jsDelivr 缓存。
