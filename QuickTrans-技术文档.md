# QuickTrans 技术文档（v3.1.2 Rust + GPUI 原生架构）

> 最后更新：2026-12-20 ｜ 适用版本：3.1.2 ｜ 作者：kmc130908
> 源码：`D:\QuickTrans-Dev\rust-gpui` ｜ 安装目录：`D:\QuickTrans` ｜ 公开仓库：https://github.com/kmc130908/QuickTrans
> 历史变更见 `CHANGELOG.md`；用户说明见 `README.md`。v3.1.2 在 v3.1.1 基础上完成全链路稳定性专项加固（Batch 1–4 及真机热键/替换防重入修复）：涵盖 SAPI5/GGUF/非 UTF-8 配置历史/日志防重入/WinRT 等比补白、PID 等待重启与 `Content-Range` 续传校验、翻译租约 RAII/`onPopupClose` 与 OCR 子进程 Job Object 托管、替换翻译全链路防重入、设置页热键组合录制/一键互换/挂起恢复，以及多屏免打扰与 Win32 钩子/句柄缓存加固。

---

## 0. 架构速览与核心特性

- **技术栈**：Rust 2024 + `gpui-kit` 0.13（Direct3D 11 / DirectComposition 硬件加速）+ `ort` 2.0（动态加载 `onnxruntime.dll` 离线 PP-OCR）+ `tokio` + `reqwest` (`rustls-tls`) + `windows` 0.61 Win32/WinRT/COM 原生绑定 + `tray-icon`（已彻底移除未使用的 `muda` 依赖）。
- **零 .NET 运行时部署**：`cargo build --release` 产出原生 `QuickTrans.exe`（`opt-level = "s"` + `lto = "thin"` + `strip = "symbols"`），离线 OCR 由 `QuickTrans.exe --ocr-worker` 子进程按需动态加载 `onnxruntime.dll` 完成，彻底摆脱 `.NET 8` 依赖；版本号统一取自 `Cargo.toml`（`3.1.2`，纯数字 SemVer，兼容旧版 C# `Version.TryParse` 无缝在线升级）。
- **单进程多窗口 + 闲置内存回收**：主进程按需创建/销毁 GPUI 窗口（翻译浮窗、设置中心、历史记录、组件下载中心、首次引导、GPUI 自绘托盘菜单），所有窗口关闭后按配置延迟（默认 60 秒，支持立即/10s/30s/1m/5m）自动执行 `SetProcessWorkingSetSizeEx` 回收工作集内存，待机工作集可回落至 1 MB 以下。
- **本地推理与多模态调度**：
  - 内置 `llama-server` 生命周期管理（绑定 Windows Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 防孤儿进程），支持 Vulkan GPU 自动加速（NVIDIA / AMD / Intel）与 CPU 兜底；`probe_gpu()` 带 4 秒超时与设备行解析（型号 + 可用显存）。
  - 三目录隔离：`text-models\`（9 款推荐纯文本模型）、`vision-models\`（11 款 `.gguf + mmproj` 视觉一体模型）、`ocr-models\`（9 款纯 CPU 离线 PP-OCRv5/v6 模型，由内置 `QuickTrans.exe --ocr-worker` + `ort` 托管）；运行时对三目录模型扫描接入目录时间戳缓存，拖动设置页滑块自动保存时零磁盘扫描。
  - 支持「纯文本 + OCR」与「视觉一体」双工作模式切换、模型秒切（延迟按需加载）与两种模式各自独立的卸载策略（常驻 / 关浮窗即卸载 / 闲置定时卸载，后台每 2 秒非阻塞检查）及翻译忙租约保护。
- **GPUI 自绘托盘菜单**：仅通过 `tray-icon` 托管托盘图标与点击事件，不依赖 Win32 原生菜单库；右键托盘时弹出无边框透明 GPUI 窗口（剥离 `WS_CAPTION`/`WS_THICKFRAME` + `WS_POPUP` + `WS_EX_TOOLWINDOW` + `DWMNCRP_DISABLED`），自动检测鼠标所在屏幕工作区与 DPI 避让任务栏与边缘，跟随当前皮肤（Win11 Fluent / Shadcn 现代 / 柔雾胶囊）、深浅主题与浮窗透明度，失焦 / `Esc` / 点击即销毁。
- **交互与动效引擎**：内置 Chromium 风格 `SmoothScroll` 物理阻尼惯性滚动与高刷 VSync 同步；翻译浮窗支持多浮窗（`pin_to_multi` / `auto_multi`）与去重高亮、隐藏原文框纯译文模式、润色/解释可开关与模型能力自动识别、几何遮挡失焦关闭、微信 `Esc` 防穿透、智能置顶让位、`WS_EX_NOACTIVATE` + IME 分离不抢焦点、真透明分层不透明度；截屏框选支持冻结桌面画面与 3 秒延时截图翻译；设置页采用即时自动保存胶囊反馈（含写盘失败红色告警态）与一键撤销本次会话修改。
- **安全与鲁棒性**：
  - **DPAPI 强加密保护**：API Key（顶层 `api_key` 及 `api_profiles` 内全部密钥）在写入 `config.json` 时使用 Windows DPAPI（`CryptProtectData` / `CryptUnprotectData`）加密为 `dpapi:<base64>`；`CryptProtectData` 失败时直接返回 `Err` 中止保存并保留旧 `config.json`，绝不降级明文落盘；换机解密失败时仅置空对应密钥并记日志；配置损坏时按时间戳备份为 `config.json.bad-YYYYMMDD-HHMMSS`（最多滚动保留最近 3 份）并弹 Toast 提示。
  - **离线 OCR 命名管道隔离**：会话管道名绑定父进程 PID 与随机后缀（`--pipe=QuickTrans_OcrWorker_<pid>_<nonce>`），服务端连接后调用 `GetNamedPipeClientProcessId` 强制校验对端等于父进程 PID，且 `ocr` 图片路径经 `canonicalize` 白名单限制在 `%TEMP%\QuickTrans\` 或程序目录内。
  - **在线更新自回滚**：更新包仅精确提取 `QuickTrans.exe` / `quicktrans-gpui.exe` 并校验 PE `MZ` 魔数与体积；替换批处理支持 `%` 路径转义与最长 5 秒句柄释放轮询，移动 `.new` 失败时自动把 `.old` 移回原路径。
- **语音朗读与历史管理**：同时枚举 WinRT OneCore 与 SAPI5 COM（`ISpObjectTokenCategory::EnumTokens`）+ 注册表兜底，完整识别 `NaturalVoiceSAPIAdapter` 桥接的 Win11 离线自然语音；支持「仅显示自然语音」过滤（无自然语音时自动回退）、去噪短名 + 原始全名 tooltip、实时刷新列表、中英混排 SSML；翻译历史与 OCR 历史共享可配置保留上限（50 / 100 / 200 / 500 / 1000 条），调低保存时自动裁切。

---

## 1. 模块索引（`D:\QuickTrans-Dev\rust-gpui\src\`）

| 模块路径 | 行数 | 职责说明 |
|---|---:|---|
| `main.rs` | 1696 | `--ocr-worker` 早期拦截、单实例互斥量、CLI 参数解析、GPUI `WindowRegistry` 多浮窗/辅助窗调度、3 秒延时截图、空闲内存回收与 `NativeEvent` 事件总线 |
| `state.rs` | 850 | `AppRuntime` 全局运行时：单 `Mutex` 原子配置读写与错误传播、模型目录时间戳扫描缓存、引擎按需加载与秒切、非阻塞闲置卸载、托盘快照构建、§6.2 并发撕裂回归测试 |
| `styles.rs` | 266 | 3 套皮肤（`Win11Fluent` / `ShadcnCompact` / `SoftCapsule`）× 深浅色 `Palette`、全局字体缩放与 GPUI 主题同步 |
| `win_bridge.rs` | 2491 | 独立 Win32 后台桥接线程：托盘图标与点击事件、4 组全局热键、双击 `Ctrl+C` 监听、按需 `Esc` 低级钩子（防穿透）、多屏混合 DPI 错位定位、几何遮挡检测与 DWM 圆角 |
| `core/config.rs` | 1295 | `AppConfig`（100% 兼容 PascalCase JSON）、Windows DPAPI 加密（失败中止不降级）、显式 `null` 清理、损坏 `.bad-YYYYMMDD-HHMMSS` 滚动 3 份备份与 Toast、`MoveFileExW` 原子替换 |
| `core/manifest.rs` | 1106 | 内置组件清单：纯文本 9 款、视觉一体 11 款、离线 OCR 9 款、OCR 引擎包，均配双镜像与 SHA-256 |
| `core/downloader.rs` | 782 | 异步后台下载队列：断点续传（`.part`）、暂停/取消清理、SHA-256 校验、Zip Slip 安全解压 |
| `core/updater.rs` | 733 | `version.json` 双源拉取、SemVer 比较、压缩包精准主程序提取/PE 校验、`%` 路径转义与失败自动回滚重启批处理 |
| `core/history.rs` | 510 | `history.json` / `ocr_history.json` 读写、跨进程命名互斥量、可配置上限与 `trim_to_limit` 自动裁切 |
| `core/i18n.rs` | 406 | 5 国语言表（`zh-CN` / `zh-TW` / `en` / `ja` / `ko`，每语种 834 键）加载、模板格式化、默认/反向目标语言联动 |
| `core/logger.rs` | 115 | `quicktrans.log` 带毫秒时间戳日志写入与超限自动轮转 |
| `engine/translator.rs` | 2270 | Prompt 模板（含 Sakura/PLaMo/词典/润色/解释与模型能力识别）、本地与视觉多模态 SSE 流式翻译、`<think>` 过滤、重复熔断、OpenAI/百度/有道/谷歌接口 |
| `engine/ocr_runtime.rs` | 1341 | 纯 Rust `ort` 动态加载 `onnxruntime.dll` 实现 PP-OCRv5/v6（Det/Cls/Rec）本地推理、`GetNamedPipeClientProcessId` 校验与截图白名单目录校验 |
| `engine/gguf.rs` | 1064 | 高速 GGUF 头部解析、`text-models\`/`vision-models\` 扫描、`mmproj` 架构兼容配对与常见模型目录自动发现 |
| `engine/llama.rs` | 907 | `llama-server` 进程池与 Job Object 托管、Vulkan/CUDA/ROCm/CPU 探测与 VRAM 行解析、忙租约与后台非阻塞卸载 |
| `engine/ocr_worker.rs` | 596 | 离线 OCR 会话命名管道客户端（带父进程 PID + 随机后缀拉起 `--ocr-worker`）、`%TEMP%\QuickTrans\` 临时截图管理与 `ocr-models\` 扫描 |
| `engine/ocr.rs` | 321 | WinRT 系统 OCR + 离线 PP-OCR 策略调度（`system`/`smart`/`offline`）、大图降采样与行文本清洗 |
| `platform/speech.rs` | 1105 | WinRT OneCore + SAPI5 COM 动态语音枚举与播放、自然语音识别/短名格式化、中英混排 SSML 与 8 秒起播超时 |
| `platform/dnd.rs` | 824 | 全屏游戏/视频识别、最近拦截记录、全屏永久放行白名单、手动进程黑名单及带应用图标的运行中桌面进程枚举 |
| `platform/screen_selector.rs` | 692 | 冻结虚拟全屏桌面快照、跨多屏双缓冲挖空物理像素框选截图器与系统光标恢复 |
| `platform/toast.rs` | 484 | 原生 Win32 分层胶囊 Toast（鼠标穿透、零常驻、分类原地刷新、最多 2 条垂直堆叠） |
| `platform/grabber.rs` | 369 | UIA 800ms 优先取词 + 剪贴板降级、选区矩形获取、替换粘贴 |
| `platform/clipboard.rs` | 284 | 原生 Win32 剪贴板重试读写、双击 `Ctrl+C` 单调时钟防误触抑制 |
| `platform/hotkey.rs` | 205 | 热键解析、常见快捷键冲突标签与零常驻系统占用实时探测 |
| `platform/autostart.rs` | 140 | `HKCU\...\Run` 开机自启同步与 `--autostart` 检测 |
| `ui/popup.rs` | 2778 | 多浮窗与去重高亮、隐藏原文框纯译文模式、词典/翻译/润色/解释切换、双击编辑重译、朗读、钉住、几何遮挡自动关闭守卫与外观实时预览窗 |
| `ui/components.rs` | 1265 | 非模态组件与模型下载中心（分类标签、精度聚合下拉、搜索/排序、实时进度与队列） |
| `ui/tray_menu.rs` | 836 | GPUI 轻量自绘托盘右键菜单（含延时 3 秒截图、全屏拦截快捷放行与二级子菜单） |
| `ui/history.rs` | 606 | 翻译历史 / OCR 历史双标签窗：实时 revision 自动刷新、关键词搜索、复制与清空 |
| `ui/motion.rs` | 416 | Chromium 风格 `SmoothScroll` 惯性平滑滚动、缓动曲线与物理像素对齐 |
| `ui/welcome.rs` | 344 | 4 页首次使用引导（顶部/底部固定、中间区防溢出可滚、第 4 页动态 GPU 硬件探测卡片） |
| `ui/settings/mod.rs` | 2026 | 6 分页设置中心宿主、350ms 防抖即时自动保存与底部状态胶囊（含写盘失败红色错误态）、一键撤销本次会话修改、异步模型/音色/进程加载 |
| `ui/settings/general.rs` | 1084 | 常规与热键页：翻译渠道、界面语言、4 组热键冲突检测、快捷语种、历史上限、全屏永久放行白名单与免打扰进程快选联动 |
| `ui/settings/widgets.rs` | 1065 | 通用设置行、带 `?` tooltip 标签、滑块+数值输入框双向绑定、可自定义菜单宽度的 `Select` 与选项 tooltip |
| `ui/settings/appearance.rs` | 585 | 外观与浮窗页：3 套皮肤、深浅主题、多浮窗策略、隐藏原文框、润色/解释开关、尺寸/透明度滑块、4+1 托盘图标与实时浮窗预览 |
| `ui/settings/api.rs` | 532 | 在线接口页：多配置管理、连通性测试、常见 OpenAI 兼容接口点击复制与一键填入、DPAPI 加密提示 |
| `ui/settings/ocr_tts.rs` | 518 | OCR 与朗读页：OCR 策略/模型列表（含打开目录）、语速/语种/加宽音色栏、仅自然语音开关、刷新语音与讲述人设置入口 |
| `ui/settings/engine.rs` | 462 | 模型与引擎页：引擎版本/GPU 加速/工作模式切换、显卡探测底部胶囊 Toast、卸载策略、文本/视觉模型列表（含打开目录与自动发现） |
| `ui/settings/about.rs` | 360 | 关于与更新页：版本号与配置目录点击复制、GitHub 项目仓库直达/复制、在线检查/下载/重启更新、引导与历史入口 |

---

## 2. 构建、测试与发版命令

```powershell
# 开发检查、风格修复与全量单元测试（当前 95 项，含 5 国 i18n 834 键审计、DPAPI 失败拦截、.bad 滚动备份、更新 PID 等待/回滚/Content-Range 校验、OCR 管道白名单与超时保护、§6.2 配置并发撕裂回归、替换翻译全链路防重入与设置页热键录制/互换校验等）
cd D:\QuickTrans-Dev\rust-gpui
cargo check
cargo test

# 编译正式版单文件（产出 target\release\QuickTrans.exe）
cargo build --release

# 打包安装包（Inno Setup 6，直接读取 rust-gpui\target\release\QuickTrans.exe）
& "C:\Users\20330\AppData\Local\Programs\Inno Setup 6\ISCC.exe" "D:\QuickTrans-Dev\installer-vulkan-lite.iss"
```

发版顺序：升 `rust-gpui/Cargo.toml` 与 `installer-vulkan-lite.iss` 版本号 → `cargo test` & `cargo build --release` → 本机覆盖 `D:\QuickTrans\QuickTrans.exe` 验证 → 打包 `QuickTrans-<ver>-win-x64.zip` + `QuickTrans-Setup-<ver>.exe` 并算 SHA-256 → 推私有仓库 `QuickTrans-Dev` 与干净公开仓库 `QuickTrans`（打 Tag `v<ver>`）→ `gh release create v<ver> -R kmc130908/QuickTrans` 上传资产 → 确认附件可下载后同步推送双仓库 `version.json` → purge jsDelivr 缓存。

---

## 6. 防回退约束（禁止回退的已修复行为，编号与源码注释严格对应）

- **§6.1 切模型秒切与按需复用**：托盘或设置页切换本地/视觉模型时，仅写配置并通过 `unload_background()` 异步卸载旧实例，**严禁在点击瞬间拉起新 `llama-server`**；真正发起推理时若同模型、同参数实例已就绪则直接复用。
- **§6.2 配置并发锁收口与原子加密写盘**：`save_full_config` 与 `update_config` 必须在同一把 `Mutex` 临界区内完成「读旧快照 → 计算差异 → DPAPI 加密写 `.tmp` → `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` 原子替换 → 更新内存」；`CryptProtectData` 或写盘失败时必须直接返回 `Err`，保留旧 `config.json` 与原内存快照，**严禁退化为非原子拷贝或明文密钥落盘**。
- **§6.3 非阻塞闲置卸载与翻译忙租约**：后台每 2 秒轮询闲置时长，流式翻译期间通过忙租约续期防止长文本推理被中途误杀；触发卸载时走 `unload_background()`，不得在异步 worker 线程同步阻塞等待子进程退出。
- **§6.4 双击 `Ctrl+C` 自操作抑制**：自身模拟取词还原剪贴板、浮窗点击复制、替换翻译粘贴前，必须通过单调时钟设置剪贴板监听抑制窗口，防止自触发二次弹窗。
- **§6.5 按需低级 `Esc` 钩子与前台让位**：仅在存在未钉住浮窗或延时截图倒计时期间挂接 `WH_KEYBOARD_LL`；设置/历史/下载中心/首次引导位于前台时不吞 `Esc`；关闭浮窗或取消延时截图时必须消费 `Esc` 事件，防止穿透误关微信等前台窗口。
- **§6.7 删空在线接口配置彻底清零**：删除最后一个 `ApiProfile` 时，必须同步清空顶层 `api_base_url` / `api_key` / `api_model` / `active_profile` 及设置页对应输入框状态，防止残留旧密钥。
- **§6.8 自动取词 800ms UIA 优先与剪贴板降级**：`grab_mode = "auto"` 时先在独立线程带 800ms 超时尝试 UIA `TextPattern`，失败或超时再降级模拟 `Ctrl+C` 并在读取后完整恢复用户原剪贴板。
- **§6.13 浮窗真透明分层联动**：`PopupOpacity` 必须联动分层窗口透明度合成，确保桌面背景真实透出且前景文字清晰可读。
- **§6.17 视觉一体模型配对与 `Alt+S` 接管校验**：扫描视觉模型时须严格校验主模型与 `mmproj` 的架构及投影维度兼容性；`Alt+S` 截图翻译仅在本地视觉模式且主模型与 `mmproj` 均存在有效时才接管直译，通用视觉模型走 `[SRC]/[TGT]` 协议并过滤 `<think>` 与尾标记。
- **§6.18 界面语言切换自动联动**：切换界面语言时，若用户尚未自定义默认目标语言或快捷语种，须自动联动为新界面语言对应的默认目标语言、反向目标语言与快捷语种。
- **§6.19 Win32 剪贴板退避重试**：剪贴板打开或写入遇其他进程瞬时占锁时必须带短退避重试，避免偶发取词或复制失败。
- **§6.20 冻结桌面跨多屏物理像素框选**：截图启动瞬间即抓取虚拟全屏冻结位图并以双缓冲遮罩框选，兼容多显示器混合负坐标与高 DPI，结束或取消后必须恢复系统光标。
- **§6.21 浮窗几何遮挡失焦与智能暂停守卫**：失焦自动关闭须结合前台窗口对浮窗的几何覆盖比例判定；处于钉住、流式推理中、语音朗读中、原文编辑态、鼠标悬停（开启悬停暂停时）或打开自身辅助窗期间必须暂停倒计时，并在推理/朗读结束后重计时。
- **§6.23 本地模型三目录隔离与双卸载策略独立**：`text-models\`、`vision-models\`、`ocr-models\` 扫描严格隔离，纯文本扫描排除 `*mmproj*.gguf`；纯文本与视觉模式各自维护独立的选中模型与卸载策略，切换模式不得互相覆盖。
- **§6.24 GGUF 头部早停解析与设置页零阻塞开窗**：GGUF 元数据解析遇到 `tokenizer.*` 大数组前即提前中止，配合运行时目录时间戳缓存避免滑块自动保存反复扫盘；设置页开窗须将模型扫描、系统音色枚举与运行进程枚举全部放入后台异步执行。
- **§6.25 下载暂停保留分片与断点续传**：暂停下载只中断当前请求并保留 `.download-{id}.part` 供后续 `HTTP Range` 续传；仅用户取消下载或最终 SHA-256 校验不匹配时才清理分片。
- **§6.26 防同语种回译归一化**：当 `SecondaryTargetLanguage` 与 `TargetLanguage` 相同时，归一化阶段必须自动清空反向目标语言并关闭 `AutoDirection`。
- **§6.27 朗读按钮高对比态与多浮窗互斥**：朗读进行中按钮保持主题强调色底 + 高对比前景，任意浮窗启动新朗读时自动同步重置其余浮窗的朗读状态。
- **§6.28 零常驻热键占用探测**：设置页热键冲突检测须跳过本进程当前已注册的热键，通过瞬时 `RegisterHotKey` + 立即 `UnregisterHotKey` 探测外部占用，绝不遗留常驻测试热键。
- **§6.29 压缩包防路径穿越与更新包精准匹配回滚**：所有 ZIP 解压必须拦截 `..`、根路径与盘符前缀（防 Zip Slip）；在线更新包仅精确匹配 `QuickTrans.exe` / `quicktrans-gpui.exe`（严禁回退取任意 `.exe`）并校验 PE `MZ` 头与体积，批处理替换失败时自动把 `.old` 回滚回原路径。

---

## 7. 待办技术债（暂不排期，想做时再开）

### §7.1 UI 层硬编码中文未走 i18n（169 行）

**现状**（2026-12-16 统计）：5 国语言已支持，但以下 8 个 UI 文件仍有**未经 `i18n::t()` 的硬编码中文字符串**，英文/日文/韩文用户会看到「中文状态栏 + 本国语言译文」的混合界面：

| 文件 | 含硬编码中文的行数 | 典型内容 |
|---|---:|---|
| `ui/popup.rs` | 41 | `"正在识别图片中的文字…"`、`"正在连接翻译引擎…"`、`"翻译失败：{err}"`、`"请求出错，请检查设置或模型状态"` |
| `ui/settings/ocr_tts.rs` | 29 | OCR 与朗读页文案 |
| `ui/settings/general.rs` | 27 | 常规与热键页文案 |
| `ui/settings/engine.rs` | 19 | 模型与引擎页文案 |
| `ui/settings/api.rs` | 18 | 在线接口页文案 |
| `ui/components.rs` | 15 | 组件与下载中心文案 |
| `ui/settings/mod.rs` | 12 | 设置中心宿主文案 |
| `ui/settings/about.rs` | 8 | 关于与更新页文案 |
| **合计** | **169** | |

**为什么现有测试抓不到**：`core/i18n.rs` 的 `all_referenced_i18n_keys_in_src_exist_in_all_five_locales` 只校验「被 `i18n::t()` 引用的键在 5 国语言表里都存在」，对**从未走 `i18n::t()` 的硬编码字符串完全无感知**，因此测试全绿也不代表 i18n 完整。

**要做时的建议顺序**：

1. **先冻结（几分钟，防继续增长）**：给 `core/i18n.rs` 加一条反向审计测试——扫描 `ui/**` 中不含 `i18n::t(` 的行里的 CJK 字符串，命中即 fail。**务必同时提供逃生舱**（如行内 `// i18n-ignore` 标记或独立白名单文件），否则日常新增一句中文提示就会被迫同步改 5 份 JSON，反而拖慢迭代；也可先只对 `ui/popup.rs`（用户每天看到的状态/错误文案）生效，其余页面继续自由迭代。
2. **再分批抽取**：优先级 `ui/popup.rs` > 设置页 > 组件页。`rust-gpui/assets/i18n/zh-CN.json` 已有 834 键、约 62 KB，扩展成本低。
3. 抽取时注意：`theme` / `ui_skin` 等字段值不属于文案，不要误抽；错误信息里的动态部分（`{err}`）应保留模板占位符。

**影响评估**：纯体验问题，不影响功能、安全与稳定性，因此不阻塞发版。

