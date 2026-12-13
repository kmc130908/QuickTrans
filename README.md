# QuickTrans

一个轻量的 Windows 桌面划词与截图翻译工具，纯AI(gemini 4 neon)写的。v3.0 起用 Rust + GPUI 完全重写，单文件原生运行，不再依赖 .NET，支持本地离线大模型、离线 OCR 和常见在线翻译接口。

## 常用快捷键

- `Ctrl+Q`：划词翻译（没选中文字时直接打开手动输入框；也可以在设置里开启「连按两次 `Ctrl+C`」触发）
- `Alt+S`：多屏截图翻译
- `Alt+C`：截图只提取文字并复制到剪贴板
- `Alt+T`：选中文字直接翻译并替换原文（聊天框、文档里比较顺手）

所有快捷键都可以在设置里自己改。

## 主要特点

- **本地模型与在线接口随便切**：内置 Vulkan 推理引擎（NVIDIA / AMD / Intel 显卡都能加速，也支持纯 CPU 跑），支持纯文本翻译模型（Hy-MT2、Qwen3、PLaMo-3、Sakura 等）、视觉一体模型（Qwen3-VL、Qwen3.5、HunyuanOCR 等），也可以配 DeepSeek、智谱、OpenAI 兼容接口、百度、有道、谷歌翻译。本地保存的 API Key 通过 Windows DPAPI 加密。
- **多种识图方案**：用纯文本模型或在线接口时，可以选 Windows 自带 OCR 或纯 CPU 离线 PP-OCRv5/v6（对艺术字和复杂排版效果更好）；切到视觉模型后，截图会直接交给视觉模型一步出译文。
- **软件内直接下模型**：自带模型下载管理，支持暂停、断点续传和关掉窗口后后台继续下。平时挂在托盘里占用很低，支持闲置自动回收内存和本地模型定时卸载。
- **看文档、写东西顺手**：单个英文单词自动切词典模式；支持「翻译 / 润色 / 解释」切换、PDF 智能去换行、双击修改原文重译、本地历史记录（保存条数可自选）；支持系统离线朗读，装上 [NaturalVoiceSAPIAdapter](https://github.com/gexgd0419/NaturalVoiceSAPIAdapter) 还能用 Win11 的自然语音。
- **界面与细节**：3 套界面风格（Win11 Fluent / Shadcn 现代 / 柔雾胶囊），深浅主题跟随系统，支持简/繁/英/日/韩 5 种界面语言、浮窗透明度和字号调节、高刷平滑滚动、托盘菜单快速切模型，以及全屏应用免打扰。

## 下载与升级

- 到 [Releases](https://github.com/kmc130908/QuickTrans/releases) 下载安装包或免安装压缩包，开箱即用，不需要额外装运行库。
- 首次使用想跑离线翻译的话，在托盘右键打开「模型下载与管理」下一个模型就行，日常用推荐 **Hy-MT2-1.8B** 或 **Qwen3-1.7B**。
- 还在用旧版（v2.6.2）的话，可以直接在托盘右键点「检查更新」升到 v3.0，原来的配置、历史和已经下好的模型都会自动保留。

## 系统要求

- Windows 10 (1809 及以上) / Windows 11，64 位系统

## 参考与致谢

本项目引擎及部分新增功能参考了以下开源项目的实现与交互思路：

- [llama.cpp](https://github.com/ggml-org/llama.cpp)：本地 GGUF 模型推理与 Vulkan / CPU 引擎
- [Qwen3](https://github.com/QwenLM/Qwen3)：轻量开源本地翻译与多模态视觉模型
- [pot-desktop](https://github.com/pot-app/pot-desktop)：划词翻译、截图 OCR、多模式与历史记录交互参考
- [Easydict](https://github.com/tisfeng/Easydict)：单词词典展示、浮窗钉住、替换翻译与 PDF 智能去换行思路参考
