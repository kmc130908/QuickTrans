# QuickTrans v3.1.1

Windows 轻量原生桌面划词翻译工具（**Rust + GPUI + llama.cpp Vulkan + ONNX Runtime**），彻底零 `.NET` 运行时依赖、开箱即用，支持本地离线纯文本/视觉一体大模型、纯 Rust 离线 PP-OCRv5/v6 与多套在线接口，闲置自动回收工作集内存。

## 主要功能

- **四种快捷触发方式与冻结延时截屏**：
  - 划词翻译 / 手动输入（`Ctrl+Q`，可选双击 `Ctrl+C`；未选中文字时直接打开手动输入框）
  - 多屏冻结桌面截图识图翻译（`Alt+S`，支持 Windows OCR、纯 Rust 离线 PP-OCR 与视觉一体模型直译，托盘支持「延时 3 秒截图翻译」）
  - 纯 OCR 截图复制文字（`Alt+C`，极速直通不翻译，带极简胶囊提示与独立 OCR 历史）
  - 一键替换翻译（`Alt+T`，翻译后直接粘贴替换原选中文字）
- **本地双模式与三目录隔离**：内置 Vulkan 通用推理引擎（NVIDIA / AMD / Intel GPU 加速 + CPU 自动兜底），模型分目录存放于 `text-models\`、`vision-models\`、`ocr-models\`；支持「纯文本 + OCR」与「视觉一体」双工作模式切换及各自独立的闲置卸载策略，三类模型列表均支持一键「打开目录」、排序、隐藏与秒切按需加载。
- **非模态组件下载中心**：分类提供纯文本翻译（9 款）、视觉一体（11 款）与离线 OCR（9 款）模型，同名不同精度聚合为下拉表格，支持暂停、断点续传、后台下载与双镜像校验。
- **多套在线接口与本机加密**：支持 OpenAI 兼容（内置 DeepSeek / 智谱 AI / 通义千问 / OpenAI 一键填入与点击复制）、百度翻译、有道智云与谷歌翻译；API Key 采用 Windows DPAPI 本机加密存储。
- **阅读、多浮窗、朗读与历史管理**：英文单词自动词典、隐藏原文框纯译文模式、翻译 / 润色 / 解释可开关与模型能力自动识别、双击原文编辑重译、PDF 智能去换行、反向目标语言防回译、多浮窗与去重高亮、几何遮挡失焦关闭与微信 `Esc` 防穿透；支持 WinRT OneCore + SAPI5 COM 离线朗读（兼容 `NaturalVoiceSAPIAdapter` Win11 自然语音，支持「仅显示自然语音」过滤与在线刷新列表）；翻译历史与 OCR 历史支持搜索、复制与自定义保留上限（50–1000 条）。
- **原生高刷界面、即时自动保存与免打扰联动**：内置 **Win11 Fluent / Shadcn 现代 / 柔雾胶囊** 3 套皮肤、5 国界面语言（简/繁/英/日/韩）、深浅主题、真透明浮窗不透明度、自定义托盘图标、Chromium 风格惯性平滑滚动、设置页即时自动保存胶囊与一键撤销本次修改、全屏自动屏蔽与永久放行白名单联动、进程黑名单，以及跟随皮肤与主题的 GPUI 轻量自绘托盘右键菜单。

## 快速开始

1. **下载安装**：前往 [Releases](https://github.com/kmc130908/QuickTrans/releases) 下载 `QuickTrans-Setup-3.1.1.exe` 安装包，或下载 `QuickTrans-3.1.1-win-x64.zip` 便携解压使用（**无需安装 .NET 运行时**；旧版本用户可直接在托盘或设置页点击「检查更新」无缝升级，自动继承原有配置与本地模型）。
2. **准备模型 / 接口**：安装后在「模型下载与管理」按需下载纯文本（9 款）、视觉一体（11 款）或离线 OCR（9 款）模型；也可在「设置 → 在线接口」一键填入常见 OpenAI 兼容接口并填写 API Key 使用。
3. **常用快捷键**：

| 操作 | 说明 |
| --- | --- |
| 选中文字 → `Ctrl+Q` | 弹出译文浮窗（按 `Esc` 关闭） |
| 未选文字 → `Ctrl+Q` | 打开手动输入翻译（`Ctrl+Enter` 提交） |
| `Alt+S` | 框选任意显示器区域进行截图 OCR / 视觉直译 |
| `Alt+C` | 框选任意显示器区域仅 OCR 识别并复制文字（不翻译） |
| 选中文字 → `Alt+T` | 翻译并直接粘贴替换原选中文字 |
| 单击 / 右键托盘图标 | 单击打开设置中心；右键弹出 GPUI 快捷菜单切换模型/接口/OCR 与检查更新 |

> 提示：管理员权限窗口受 Windows UIPI 限制无法直接划词，可使用 `Alt+S` 截图翻译。

## 参考与致谢

- [GPUI (Zed)](https://github.com/zed-industries/zed) & [GPUI Kit](https://github.com/longbridge/gpui-kit)：Rust GPU 加速原生桌面渲染框架与组件库
- [llama.cpp](https://github.com/ggml-org/llama.cpp)：本地 GGUF 模型推理与 Vulkan / CPU 加速引擎
- [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) & [ort](https://github.com/pykeio/ort)：多语种离线 OCR 模型与纯 Rust ONNX 推理支持
- [Qwen](https://github.com/QwenLM/Qwen3) / [Hy-MT](https://github.com/Tencent-Hunyuan/Hy-MT) / [SakuraLLM](https://github.com/SakuraLLM/SakuraLLM) / [Gemma](https://ai.google.dev/gemma)：开源本地翻译与视觉模型生态
- [pot-desktop](https://github.com/pot-app/pot-desktop)：划词翻译、截图 OCR、多模式与历史记录交互参考
- [Easydict](https://github.com/tisfeng/Easydict)：单词词典展示、浮窗钉住、替换翻译与 PDF 智能去换行思路参考
- [Orbit](https://github.com/Yasine8710/orbit)：极简纯译文浮窗展示思路参考
