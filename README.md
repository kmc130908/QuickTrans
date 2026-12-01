# QuickTrans

Windows 轻量桌面划词翻译工具（.NET 8 + WPF + llama.cpp Vulkan），支持本地离线文本/视觉大模型、纯 CPU 离线 PP-OCRv5/v6 与在线接口，极低待机内存（约 17–20 MB）。

## 主要功能

- **多种触发方式**：划词翻译（`Ctrl+Q`）、手动输入（未选文字按 `Ctrl+Q`）、多屏截图 OCR / 视觉直译（`Alt+S`）、一键替换翻译（`Alt+R`）、可选快速连按两次 `Ctrl+C` 翻译。
- **本地双模式与三目录隔离**：内置 Vulkan 通用推理引擎（NVIDIA / AMD / Intel 显卡加速 + 纯 CPU 自动兜底，CPU 模式零显存），将模型按类别隔离至 `text-models\`、`vision-models\`、`ocr-models\`，支持在「纯文本 + OCR」与「视觉一体」两种本地工作模式间一键切换，各自保存独立的闲置卸载策略；模型列表支持「移除」隐藏（不删本地文件）与「刷新」恢复、多种排序及秒切按需加载。
- **非模态下载中心与后台断点续传**：提供「纯文本 (9) / 离线 OCR (6) / 视觉一体 (11)」分类下载与同名精度下拉聚合（涵盖 Hy-MT2、Qwen3/3.5、Qwen3-VL、Gemma-3、HunyuanOCR-1.5、PLaMo-3、Sakura 及 PP-OCRv5/v6）；下载窗口可自由移动不锁设置页，支持暂停、断点续传与取消清理，关闭下载页或设置页后仍由主进程在后台持续下载，并在两页面同步展示实时下载队列。
- **视觉一体 & 离线 PP-OCRv5/v6**：选用 `.gguf + mmproj` 视觉一体模型时，`Alt+S` 单次请求直接识图+翻译；使用纯文本或在线接口时，可选 Windows OCR 或纯 CPU 离线 PP-OCRv5/v6（支持艺术字与一键高精度重识）。
- **智能语言联动与阅读写作增强**：界面语言自动联动默认目标语言，支持自定义「反向目标语言」防止多语种同语种回译；英文单词自动词典模式、一键分别「复制原文」/「复制译文」、双击「编辑」重译、「翻译 / 润色 / 解释」一键切换、PDF 智能去换行；支持 WinRT OneCore + 经典 SAPI5 多语种离线语音朗读（可搭配 GitHub 开源 `NaturalVoiceSAPIAdapter` 使用 Windows 11 自然音色，支持中英混排自动切音与一键试听）。
- **界面与高刷体验**：5 国界面语言（简/繁/英/日/韩，切换零卡顿）、浅色 / 深色 / 跟随系统实时主题、4 套高清图标、Win11 风格托盘右键菜单、界面字号与浮窗尺寸自由调节、高刷硬件加速平滑滚动、浮窗钉住 `📌`、本地翻译历史（最近 100 条）、全屏与进程黑名单免打扰。
- **极低内存与 ReadyToRun 极速启动**：浮窗、设置页、历史窗独立子进程运行并启用 ReadyToRun 预编译与极速 GGUF 头部扫描，关闭即归还内存。

## 基础使用

1. **下载安装**：前往 [Releases](https://github.com/kmc130908/QuickTrans/releases) 下载 `QuickTrans-Vulkan-Lite-Setup-*.exe`：
   - 依赖系统 **.NET 8 桌面运行时（x64）**；若系统尚未安装，安装向导将自动引导在安装器内一键下载安装或跳转微软官网安装。
2. **准备模型 / 接口**：安装后在「设置 → 模型与引擎 → 下载模型…」按分类下载纯文本模型（9 款）、离线 OCR 模型（6 款）或视觉一体模型（11 款），或将模型放入安装目录 `text-models\` / `vision-models\` / `ocr-models\`；也可在「设置 → 在线接口」填入 API 使用。
3. **常用操作**：

| 操作 | 说明 |
| --- | --- |
| 选中文字 → `Ctrl+Q` | 弹出译文浮窗（再次按 `Ctrl+Q` 或 `Esc` 关闭） |
| 未选文字 → `Ctrl+Q` | 打开手动输入翻译（`Ctrl+Enter` 提交） |
| `Alt+S` | 框选任意显示器区域进行截图 OCR / 视觉直译 |
| 选中文字 → `Alt+R` | 翻译并直接粘贴替换原选中文字 |
| 单击 / 右键托盘图标 | 单击打开偏好设置；右键快捷切换翻译模型、OCR 模型、在线接口与推理设备 |

> 提示：管理员权限窗口受 Windows UIPI 限制无法直接划词，可使用 `Alt+S` 截图翻译。

## 参考与致谢

本项目引擎及部分新增功能参考了以下开源项目的实现与交互思路：

- [llama.cpp](https://github.com/ggml-org/llama.cpp)：本地 GGUF 模型推理与 Vulkan / CPU 引擎
- [Qwen3](https://github.com/QwenLM/Qwen3)：轻量开源本地翻译与多模态视觉模型
- [pot-desktop](https://github.com/pot-app/pot-desktop)：划词翻译、截图 OCR、多模式与历史记录交互参考
- [Easydict](https://github.com/tisfeng/Easydict)：单词词典展示、浮窗钉住、替换翻译与 PDF 智能去换行思路参考
