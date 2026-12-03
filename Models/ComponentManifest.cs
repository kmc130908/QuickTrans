namespace QuickTrans.Models;

/// <summary>可下载组件清单。程序内置一份兜底，也可以从远端 URL 拉取最新版。</summary>
public sealed class ComponentManifest
{
    public string Version { get; set; } = "1";
    public List<ComponentItem> Components { get; set; } = new();
}

/// <summary>多文件组件（例如一套 ONNX OCR 模型包含 det + rec + cls）中的单个文件定义。</summary>
public sealed class ComponentFile
{
    public string FileName { get; set; } = "";
    public long SizeBytes { get; set; }
    /// <summary>国际源直连地址。</summary>
    public string Url { get; set; } = "";
    /// <summary>国内源镜像/直连地址。</summary>
    public string MirrorUrl { get; set; } = "";
    public string Sha256 { get; set; } = "";
}

/// <summary>一个可下载的组件（引擎或模型）。</summary>
public sealed class ComponentItem
{
    /// <summary>唯一标识，如 model-qwen3-06b / ocr-ppocrv6-small。</summary>
    public string Id { get; set; } = "";

    /// <summary>所属同名分组 ID（例如 group-ppocrv6），同一分组在下载列表合并为单卡片 + 精度/规格下拉。</summary>
    public string GroupId { get; set; } = "";

    /// <summary>下拉选项显示名（例如 Small 均衡推荐 / Q4_K_M · 3.11 GB）。</summary>
    public string VariantLabel { get; set; } = "";

    /// <summary>界面显示名。</summary>
    public string Name { get; set; } = "";

    /// <summary>一句话特点说明。</summary>
    public string Description { get; set; } = "";

    /// <summary>类别：engine、model、vision-model、ocr-engine 或 ocr-model。</summary>
    public string Kind { get; set; } = "model";

    /// <summary>下载总体积，用于界面提示。</summary>
    public long SizeBytes { get; set; }

    /// <summary>国际源地址（HF / GitHub / modelscope.ai）。</summary>
    public string Url { get; set; } = "";

    /// <summary>国内源地址（ModelScope / HF-Mirror / ghfast）。为空则回落主地址。</summary>
    public string MirrorUrl { get; set; } = "";

    /// <summary>下载完成后校验用，为空则跳过校验。</summary>
    public string Sha256 { get; set; } = "";

    /// <summary>解压或存放目标子目录（相对于软件根目录），如 text-models、vision-models\Qwen3.5-4B-Vision、ocr-models\ppocr-v6-small。</summary>
    public string Target { get; set; } = "";

    /// <summary>压缩格式：zip、none（单文件）或 multi（多文件套装）。</summary>
    public string ArchiveKind { get; set; } = "zip";

    /// <summary>装好后应存在的文件名，用于判断是否已安装。</summary>
    public string CheckFile { get; set; } = "";

    /// <summary>模型文件名匹配前缀：只要目录（或外部模型）中存在同系列 .gguf，也识别为已安装。</summary>
    public string[] MatchPrefixes { get; set; } = Array.Empty<string>();

    /// <summary>多文件组件的文件列表（ArchiveKind="multi" 时使用）。</summary>
    public List<ComponentFile>? Files { get; set; }

    public string SizeText => SizeBytes >= 1024L * 1024 * 1024
        ? $"{SizeBytes / 1024.0 / 1024 / 1024:F2} GB"
        : $"{SizeBytes / 1024.0 / 1024:F0} MB";
}

/// <summary>
/// 内置组件清单（同时提供国内源 MirrorUrl 与国际源 Url，由用户选择下载通道）。
/// </summary>
public static class DefaultManifest
{
    private const string RepoBase =
        "https://github.com/kmc130908/QuickTrans/releases/download/v1.1.0";
    private const string EngineRepoBase =
        "https://github.com/kmc130908/QuickTrans/releases/download/v2.0.0";
    private const string OcrEngineRepoBase =
        "https://github.com/kmc130908/QuickTrans/releases/download/v2.6.1";

    private const string MsOcrBase =
        "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx";
    private const string GlobalOcrBase =
        "https://modelscope.ai/models/RapidAI/RapidOCR/resolve/master/onnx";

    private static ComponentFile OcrFile(string relPath, long sizeBytes) => new()
    {
        FileName = System.IO.Path.GetFileName(relPath),
        SizeBytes = sizeBytes,
        Url = $"{GlobalOcrBase}/{relPath}",
        MirrorUrl = $"{MsOcrBase}/{relPath}",
    };

    public static ComponentManifest Create() => new()
    {
        Version = "5",
        Components = new List<ComponentItem>
        {
            new()
            {
                Id = "engine-vulkan",
                Name = "Vulkan 通用 GPU 加速引擎",
                Description = "支持 NVIDIA / AMD / Intel 全系显卡加速（仅 31MB，并自带 CPU 兜底）。不装只能用 CPU，速度慢 3–4 倍。",
                Kind = "engine",
                SizeBytes = 32_840_864L,
                Url = $"{EngineRepoBase}/engine-vulkan.zip",
                MirrorUrl = $"https://ghfast.top/{EngineRepoBase}/engine-vulkan.zip",
                Sha256 = "4C9AA655405F5A5FA5498968F70969F8CB410EA8EFDCE37A9D8BA7C7EE9FB982",
                Target = "engine",
                ArchiveKind = "zip",
                CheckFile = "ggml-vulkan.dll",
            },

            // ==================== 1. 纯文本翻译模型（落盘至 text-models\） ====================
            new()
            {
                Id = "model-hymt2-18b",
                GroupId = "group-hymt2",
                VariantLabel = "1.8B · Q4_K_M（1.06GB，专精推荐）",
                Name = "Hy-MT2-1.8B（1.06GB，中英专精稳健）",
                Description = "专用机器翻译架构，中英长难句准确稳定、不乱输出解释废话且无繁体误转风险（本项目自行量化发布）。",
                Kind = "model",
                SizeBytes = 1_133_080_448L,
                Url = $"{RepoBase}/Hy-MT2-1.8B-Q4_K_M.gguf",
                MirrorUrl = $"https://ghfast.top/{RepoBase}/Hy-MT2-1.8B-Q4_K_M.gguf",
                Sha256 = "DC5F44FCF1FA496EE7AD725982C0C8C553A4DE00259B53AF84C4B89FB0C06699",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "Hy-MT2-1.8B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Hy-MT2-1.8B", "HY-MT1.5-1.8B", "HY-MT-1.8B" },
            },
            new()
            {
                Id = "model-qwen3-17b",
                GroupId = "group-qwen3",
                VariantLabel = "1.7B · Q4_K_M（1.03GB，综合推荐）",
                Name = "Qwen3-1.7B（1.03GB，综合推荐）",
                Description = "Q4_K_M 量化。兼顾多语种互译、单词词典解析、文本润色与代码/术语解释，综合性价比高。",
                Kind = "model",
                SizeBytes = 1_107_409_472L,
                Url = "https://huggingface.co/unsloth/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3-1.7B-GGUF/resolve/master/Qwen3-1.7B-Q4_K_M.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "Qwen3-1.7B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3-1.7B" },
            },
            new()
            {
                Id = "model-qwen3-06b",
                GroupId = "group-qwen3",
                VariantLabel = "0.6B · Q4_K_M（378MB，极轻极快）",
                Name = "Qwen3-0.6B（378MB，最轻快）",
                Description = "Q4_K_M 量化。体积最小、首字响应极快，显存/内存门槛最低，适合轻度划词与低配 CPU 电脑看大意。",
                Kind = "model",
                SizeBytes = 396_705_472L,
                Url = "https://huggingface.co/unsloth/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3-0.6B-GGUF/resolve/master/Qwen3-0.6B-Q4_K_M.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "Qwen3-0.6B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3-0.6B" },
            },
            new()
            {
                Id = "model-qwen35-4b",
                GroupId = "group-qwen35-text",
                VariantLabel = "4B · UD-Q4_K_XL（2.71GB，旗舰全能）",
                Name = "Qwen3.5-4B UD-Q4_K_XL（2.71GB，旗舰全能）",
                Description = "Unsloth 动态高精度 4-bit 量化（仅主模型权重）。翻译信达雅、术语解释/润色/词典全能，推荐 ≥8GB 显存。",
                Kind = "model",
                SizeBytes = 2_912_109_728L,
                Url = "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "Qwen3.5-4B-UD-Q4_K_XL.gguf",
                MatchPrefixes = new[] { "Qwen3.5-4B" },
            },
            new()
            {
                Id = "model-translategemma-4b",
                GroupId = "group-translategemma",
                VariantLabel = "4B · Q4_K_M（2.32GB，55 语专精）",
                Name = "TranslateGemma-4B-IT（2.32GB，Google 开源多语专精）",
                Description = "Q4_K_M 量化（基于 Gemma 3 架构，覆盖 55 种语言）。欧美语系、长段落上下文连贯性与多语互译质量出色。",
                Kind = "model",
                SizeBytes = 2_489_909_760L,
                Url = "https://huggingface.co/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "translategemma-4b-it.Q4_K_M.gguf",
                MatchPrefixes = new[] { "translategemma-4b" },
            },
            new()
            {
                Id = "model-plamo3-2b",
                GroupId = "group-plamo3",
                VariantLabel = "2B · Q4_K_M（1.68GB，高精推荐）",
                Name = "PLaMo-3-Translate-2B（1.68GB，日英高精专精）",
                Description = "Q4_K_M 量化，支持 53 种语言。在日语复杂从句、敬语及英日互译准确度上明显优于 0.8B 轻量版。",
                Kind = "model",
                SizeBytes = 1_807_203_040L,
                Url = "https://huggingface.co/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "plamo-3-translate-2b-Q4_K_M.gguf",
                MatchPrefixes = new[] { "plamo-3-translate-2b" },
            },
            new()
            {
                Id = "model-plamo3-08b",
                GroupId = "group-plamo3",
                VariantLabel = "0.8B · Q4_K_M（547MB，轻量版）",
                Name = "PLaMo-3-Translate-0.8B（547MB，日英专精轻量版）",
                Description = "Q4_K_M 量化（PFN 专用翻译模型）。对日语口语、技术文档与英互译自然流畅，轻巧省资源。",
                Kind = "model",
                SizeBytes = 573_126_848L,
                Url = "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "plamo-3-translate-0.8b-Q4_K_M.gguf",
                MatchPrefixes = new[] { "plamo-3-translate-0.8b" },
            },
            new()
            {
                Id = "model-sakura-15b-q5ks",
                GroupId = "group-sakura15",
                VariantLabel = "1.5B · Q5_K_S（1.17GB，均衡推荐）",
                Name = "Sakura-1.5B-v1.0 Q5_K_S（1.17GB，轻小说/Galgame 日译中）",
                Description = "二次元与日系小说专精微调（基于 Qwen2.5-1.5B），日译中人称代词与语气还原地道；Q5KS 兼顾体积与精度。",
                Kind = "model",
                SizeBytes = 1_259_173_504L,
                Url = "https://huggingface.co/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                MirrorUrl = "https://hf-mirror.com/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                MatchPrefixes = new[] { "sakura-1.5b-qwen2.5-v1.0-q5ks", "sakura-1.5b-qwen2.5-v1.0-q5_k_s" },
            },
            new()
            {
                Id = "model-sakura-15b-fp16",
                GroupId = "group-sakura15",
                VariantLabel = "1.5B · FP16（3.32GB，无损原精度）",
                Name = "Sakura-1.5B-v1.0 FP16（3.32GB，日译中无损原精度）",
                Description = "半精度无损 GGUF（基于 Qwen2.5-1.5B）。日译中完全保留原模型精度，模型自身约 3.3GB，推荐 ≥8GB 显存充裕设备使用。",
                Kind = "model",
                SizeBytes = 3_560_416_256L,
                Url = "https://huggingface.co/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                MirrorUrl = "https://hf-mirror.com/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                Target = "text-models",
                ArchiveKind = "none",
                CheckFile = "sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                MatchPrefixes = new[] { "sakura-1.5b-qwen2.5-v1.0-fp16" },
            },

            // ==================== 2. 离线 OCR 引擎与模型（落盘至 ocr-engine\ 与 ocr-models\） ====================
            new()
            {
                Id = "ocr-engine",
                Name = "离线 OCR 推理子进程（ONNX Runtime CPU）",
                Description = "独立外置进程（约 4.7MB 压缩包），纯 CPU 运行零显存占用，关闭内存池累积，用完自动退出不占日常内存。",
                Kind = "ocr-engine",
                SizeBytes = 4_940_252L,
                Url = $"{OcrEngineRepoBase}/ocr-engine.zip",
                MirrorUrl = $"https://ghfast.top/{OcrEngineRepoBase}/ocr-engine.zip",
                Sha256 = "68DDC5EAB3F5EBBE9787D7E1C040FC4773FF40EB5908C04EADCA51BAC14F6F33",
                Target = "ocr-engine",
                ArchiveKind = "zip",
                CheckFile = "QuickTrans.OcrWorker.exe",
            },
            new()
            {
                Id = "ocr-ppocrv6-small",
                GroupId = "group-ppocrv6",
                VariantLabel = "Small · 均衡主力推荐（31MB，50 语统一词表）",
                Name = "PP-OCRv6 Small 均衡版（det + rec + cls，31MB）",
                Description = "阿里魔搭 RapidOCR 直连。PaddleOCR 新一代架构（18,708 字 50 语种统一词表），兼顾低 CPU 占用与高精度中英日韩识别。",
                Kind = "ocr-model",
                SizeBytes = 9_929_594L + 21_234_383L + 1_018_508L,
                Target = @"ocr-models\ppocr-v6-small",
                ArchiveKind = "multi",
                CheckFile = "PP-OCRv6_rec_small.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594L),
                    OcrFile("PP-OCRv6/rec/PP-OCRv6_rec_small.onnx", 21_234_383L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv6-tiny",
                GroupId = "group-ppocrv6",
                VariantLabel = "Tiny · 极速轻量（7MB，低配首选）",
                Name = "PP-OCRv6 Tiny 极速版（det + rec + cls，7MB）",
                Description = "1.5M 超轻量化网络，体积仅约 7MB，响应极快、内存开销极低，适合老旧笔记本与常规清晰界面截屏。",
                Kind = "ocr-model",
                SizeBytes = 1_829_618L + 4_489_813L + 1_018_508L,
                Target = @"ocr-models\ppocr-v6-tiny",
                ArchiveKind = "multi",
                CheckFile = "PP-OCRv6_rec_tiny.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv6/det/PP-OCRv6_det_tiny.onnx", 1_829_618L),
                    OcrFile("PP-OCRv6/rec/PP-OCRv6_rec_tiny.onnx", 4_489_813L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv6-hybrid",
                GroupId = "group-ppocrv6",
                VariantLabel = "混搭高精 · Small det + Medium rec（84MB）",
                Name = "PP-OCRv6 混搭高精版（Small det + Medium rec + cls，84MB）",
                Description = "轻量 Small 检测搭配 34.5M 级 Medium 识别网络：艺术字/生僻字/50 语密集小字精度大幅提升，同时避开 Medium 检测的内存上涨。",
                Kind = "ocr-model",
                SizeBytes = 9_929_594L + 76_629_984L + 1_018_508L,
                Target = @"ocr-models\ppocr-v6-hybrid",
                ArchiveKind = "multi",
                CheckFile = "PP-OCRv6_rec_medium.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594L),
                    OcrFile("PP-OCRv6/rec/PP-OCRv6_rec_medium.onnx", 76_629_984L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv6-medium",
                GroupId = "group-ppocrv6",
                VariantLabel = "Medium · 完整高精（133MB，Server 级）",
                Name = "PP-OCRv6 Medium 完整高精版（det + rec + cls，133MB）",
                Description = "全链路 34.5M 级 Medium 检测+识别网络，微弱对比度与密集多语文档框选最准，识别耗时与 CPU 内存占用高于 Small/混搭版。",
                Kind = "ocr-model",
                SizeBytes = 62_119_454L + 76_629_984L + 1_018_508L,
                Target = @"ocr-models\ppocr-v6-medium",
                ArchiveKind = "multi",
                CheckFile = "PP-OCRv6_rec_medium.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv6/det/PP-OCRv6_det_medium.onnx", 62_119_454L),
                    OcrFile("PP-OCRv6/rec/PP-OCRv6_rec_medium.onnx", 76_629_984L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv6-manga",
                GroupId = "group-ppocrv6",
                VariantLabel = "日漫专精 · Small det + Manga rec（31MB）",
                Name = "PP-OCRv6 日漫专精版（Small det + Manga rec + cls，31MB）",
                Description = "基于 PP-OCRv6 Small 针对日漫/轻小说/竖排气泡与手写拟声词微调的识别模型，搭配 Small 检测与方向分类，生肉漫画与竖排日文识别大幅提升。",
                Kind = "ocr-model",
                SizeBytes = 9_929_594L + 21_143_614L + 1_018_508L + 74_947L,
                Target = @"ocr-models\ppocr-v6-manga",
                ArchiveKind = "multi",
                CheckFile = "ppocr-rec-v6-small-manga.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv6/det/PP-OCRv6_det_small.onnx", 9_929_594L),
                    new()
                    {
                        FileName = "ppocr-rec-v6-small-manga.onnx",
                        SizeBytes = 21_143_614L,
                        Url = "https://huggingface.co/fumetodev/PP-OCRv6_small_rec_manga_ONNX/resolve/main/ppocr-rec-v6-small-manga.onnx",
                        MirrorUrl = "https://hf-mirror.com/fumetodev/PP-OCRv6_small_rec_manga_ONNX/resolve/main/ppocr-rec-v6-small-manga.onnx",
                        Sha256 = "C5CC5038A98C3DF3E2D37DE5716F603E2B0BCD3536C74078FDD91876A48A25EF",
                    },
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                    new()
                    {
                        FileName = "ppocrv6_dict.txt",
                        SizeBytes = 74_947L,
                        Url = "https://modelscope.ai/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt",
                        MirrorUrl = "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/paddle/PP-OCRv6/rec/PP-OCRv6_rec_small/ppocrv6_dict.txt",
                    },
                },
            },
            new()
            {
                Id = "ocr-ppocrv5-mobile",
                GroupId = "group-ppocrv5",
                VariantLabel = "Mobile · 均衡经典（21MB）",
                Name = "PP-OCRv5 均衡版（det + rec + cls，21MB）",
                Description = "经典 PP-OCRv5 轻量版。含检测、中英日识别与方向分类（支持竖排与倒置字），实测约 58MB 私有内存。",
                Kind = "ocr-model",
                SizeBytes = 4_819_576L + 16_631_306L + 1_018_508L,
                Target = @"ocr-models\ppocr-v5-mobile",
                ArchiveKind = "multi",
                CheckFile = "ch_PP-OCRv5_rec_mobile.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576L),
                    OcrFile("PP-OCRv5/rec/ch_PP-OCRv5_rec_mobile.onnx", 16_631_306L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv5-server-rec",
                GroupId = "group-ppocrv5",
                VariantLabel = "混搭高精 · mobile det + server rec（86MB）",
                Name = "PP-OCRv5 高精混搭版（mobile_det + server_rec + cls，86MB）",
                Description = "轻量检测搭配 PP-OCRv5 Server 识别网络，复杂字体、花体艺术字与生僻字更准，内存占用克制。",
                Kind = "ocr-model",
                SizeBytes = 4_819_576L + 84_577_022L + 1_018_508L,
                Target = @"ocr-models\ppocr-v5-server-rec",
                ArchiveKind = "multi",
                CheckFile = "ch_PP-OCRv5_rec_server.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576L),
                    OcrFile("PP-OCRv5/rec/ch_PP-OCRv5_rec_server.onnx", 84_577_022L),
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv5-korean",
                GroupId = "group-ppocrv5",
                VariantLabel = "韩语专精 · mobile det + korean rec（18MB）",
                Name = "PP-OCRv5 韩语专精版（mobile det + korean rec + cls，18MB）",
                Description = "阿里魔搭 RapidOCR 直连。专为韩语（Hangul）及韩英混排优化的轻量识别网络，韩漫、韩游与韩文界面截图精度优于通用中文模型。",
                Kind = "ocr-model",
                SizeBytes = 4_819_576L + 13_488_748L + 1_018_508L,
                Target = @"ocr-models\ppocr-v5-korean",
                ArchiveKind = "multi",
                CheckFile = "korean_PP-OCRv5_rec_mobile.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576L),
                    new()
                    {
                        FileName = "korean_PP-OCRv5_rec_mobile.onnx",
                        SizeBytes = 13_488_748L,
                        Url = $"{GlobalOcrBase}/PP-OCRv5/rec/korean_PP-OCRv5_rec_mobile.onnx",
                        MirrorUrl = $"{MsOcrBase}/PP-OCRv5/rec/korean_PP-OCRv5_rec_mobile.onnx",
                        Sha256 = "CD6E2EA50F6943CA7271EB8C56A877A5A90720B7047FE9C41A2E541A25773C9B",
                    },
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },
            new()
            {
                Id = "ocr-ppocrv5-eslav",
                GroupId = "group-ppocrv5",
                VariantLabel = "俄语/东斯拉夫语专精 · mobile det + eslav rec（13MB）",
                Name = "PP-OCRv5 俄语/东斯拉夫语专精版（mobile det + eslav rec + cls，13MB）",
                Description = "阿里魔搭 RapidOCR 直连。专为俄语、乌克兰语、白俄罗斯语等西里尔字母及俄英混排优化的轻量识别网络，体积小巧、识别精准。",
                Kind = "ocr-model",
                SizeBytes = 4_819_576L + 7_911_802L + 1_018_508L,
                Target = @"ocr-models\ppocr-v5-eslav",
                ArchiveKind = "multi",
                CheckFile = "eslav_PP-OCRv5_rec_mobile.onnx",
                Files = new List<ComponentFile>
                {
                    OcrFile("PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx", 4_819_576L),
                    new()
                    {
                        FileName = "eslav_PP-OCRv5_rec_mobile.onnx",
                        SizeBytes = 7_911_802L,
                        Url = $"{GlobalOcrBase}/PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile.onnx",
                        MirrorUrl = $"{MsOcrBase}/PP-OCRv5/rec/eslav_PP-OCRv5_rec_mobile.onnx",
                        Sha256 = "08705D6721849B1347D26187F15A5E362C431963A2A62BFFF4FEAC578C489AAB",
                    },
                    OcrFile("PP-OCRv5/cls/ch_PP-LCNet_x0_25_textline_ori_cls_mobile.onnx", 1_018_508L),
                },
            },

            // ==================== 3. 视觉翻译一体模型（含 mmproj，落盘至 vision-models\） ====================
            new()
            {
                Id = "vision-qwen35-2b",
                GroupId = "group-vision-qwen35",
                VariantLabel = "2B · Q4_K_M + mmproj-F16（1.82GB，轻量主力推荐）",
                Name = "Qwen3.5-2B 视觉一体（1.82GB，轻量主力推荐）",
                Description = "主模型 Q4_K_M（1.19GB）+ mmproj-F16（637MB）。显存占用比 4B 版省近一半，兼具精准多语 OCR 与自然流畅的划词/截图翻译体验。",
                Kind = "vision-model",
                SizeBytes = 1_280_835_840L + 668_227_264L,
                Target = @"vision-models\Qwen3.5-2B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3.5-2B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3.5-2B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3.5-2B-Q4_K_M.gguf",
                        SizeBytes = 1_280_835_840L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/Qwen3.5-2B-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-2B-GGUF/resolve/master/Qwen3.5-2B-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 668_227_264L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-2B-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-qwen35-08b",
                GroupId = "group-vision-qwen35",
                VariantLabel = "0.8B · Q4_K_M + mmproj-F16（703MB，极轻入门）",
                Name = "Qwen3.5-0.8B 视觉一体（703MB，极轻入门）",
                Description = "主模型 Q4_K_M（508MB）+ mmproj-F16（195MB）。体积最小、显存门槛最低（约 1GB 级），常规清晰截图可直接识别并翻译。",
                Kind = "vision-model",
                SizeBytes = 532_517_120L + 204_987_232L,
                Target = @"vision-models\Qwen3.5-0.8B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3.5-0.8B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3.5-0.8B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3.5-0.8B-Q4_K_M.gguf",
                        SizeBytes = 532_517_120L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/main/Qwen3.5-0.8B-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-0.8B-GGUF/resolve/master/Qwen3.5-0.8B-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 204_987_232L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-0.8B-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-qwen35-4b",
                GroupId = "group-vision-qwen35",
                VariantLabel = "4B · UD-Q4_K_XL + mmproj-F16（3.34GB，旗舰全能）",
                Name = "Qwen3.5-4B UD-Q4_K_XL 视觉一体（3.34GB，旗舰全能）",
                Description = "主模型 UD-Q4_K_XL（2.71GB）+ mmproj-F16（641MB）。复杂艺术字、小字密集排版识别与中英日多语信达雅翻译兼得，建议 ≥8–12GB 显存。",
                Kind = "vision-model",
                SizeBytes = 2_912_109_728L + 672_423_616L,
                Target = @"vision-models\Qwen3.5-4B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3.5-4B-UD-Q4_K_XL.gguf",
                MatchPrefixes = new[] { "Qwen3.5-4B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3.5-4B-UD-Q4_K_XL.gguf",
                        SizeBytes = 2_912_109_728L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 672_423_616L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-qwen35-9b",
                GroupId = "group-vision-qwen35",
                VariantLabel = "9B · Q4_K_M + mmproj-F16（6.15GB，高显存旗舰）",
                Name = "Qwen3.5-9B Q4_K_M 视觉一体（6.15GB，高显存旗舰）",
                Description = "主模型 Q4_K_M（5.29GB）+ mmproj-F16（876MB）。长难句理解、专业术语、复杂视觉排版全能旗舰，建议 ≥12–16GB 显存。",
                Kind = "vision-model",
                SizeBytes = 5_680_522_464L + 918_166_080L,
                Target = @"vision-models\Qwen3.5-9B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3.5-9B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3.5-9B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3.5-9B-Q4_K_M.gguf",
                        SizeBytes = 5_680_522_464L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-9B-GGUF/resolve/master/Qwen3.5-9B-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 918_166_080L,
                        Url = "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-9B-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-qwen3-vl-2b",
                GroupId = "group-vision-qwen3vl",
                VariantLabel = "2B · Q4_K_M + mmproj-Q8_0（1.45GB，轻量视觉专精）",
                Name = "Qwen3-VL-2B-Instruct 视觉一体（1.45GB，视觉专精轻量）",
                Description = "主模型 Q4_K_M（1.03GB）+ 专版 mmproj-Q8_0（424MB）。专注视觉理解与小字 OCR 定位，识别扎实、显存克制。",
                Kind = "vision-model",
                SizeBytes = 1_107_409_952L + 445_053_216L,
                Target = @"vision-models\Qwen3-VL-2B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3VL-2B-Instruct-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3VL-2B", "Qwen3-VL-2B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3VL-2B-Instruct-Q4_K_M.gguf",
                        SizeBytes = 1_107_409_952L,
                        Url = "https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/main/Qwen3VL-2B-Instruct-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/master/Qwen3VL-2B-Instruct-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf",
                        SizeBytes = 445_053_216L,
                        Url = "https://huggingface.co/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/main/mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf",
                        MirrorUrl = "https://modelscope.cn/models/Qwen/Qwen3-VL-2B-Instruct-GGUF/resolve/master/mmproj-Qwen3VL-2B-Instruct-Q8_0.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-qwen3-vl-4b",
                GroupId = "group-vision-qwen3vl",
                VariantLabel = "4B · Q4_K_M + mmproj-F16（3.10GB，密集文档更稳）",
                Name = "Qwen3-VL-4B-Instruct 视觉一体（3.10GB，高精视觉识别）",
                Description = "主模型 Q4_K_M（2.33GB）+ mmproj-F16（797MB）。复杂艺术字、密集多栏截图与多语言 OCR 能力显著优于 2B 版，建议 ≥8–12GB 显存。",
                Kind = "vision-model",
                SizeBytes = 2_497_281_664L + 836_180_256L,
                Target = @"vision-models\Qwen3-VL-4B-Vision",
                ArchiveKind = "multi",
                CheckFile = "Qwen3VL-4B-Instruct-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3VL-4B", "Qwen3-VL-4B" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "Qwen3VL-4B-Instruct-Q4_K_M.gguf",
                        SizeBytes = 2_497_281_664L,
                        Url = "https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/Qwen3VL-4B-Instruct-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/master/Qwen3VL-4B-Instruct-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-Qwen3VL-4B-Instruct-F16.gguf",
                        SizeBytes = 836_180_256L,
                        Url = "https://huggingface.co/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/main/mmproj-Qwen3VL-4B-Instruct-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/Qwen/Qwen3-VL-4B-Instruct-GGUF/resolve/master/mmproj-Qwen3VL-4B-Instruct-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-gemma3-4b-q4",
                GroupId = "group-vision-gemma3",
                VariantLabel = "4B · Q4_K_M + mmproj-F16（3.11GB，均衡推荐）",
                Name = "Gemma-3-4B-IT 视觉一体 Q4_K_M（3.11GB，Google 多语视觉）",
                Description = "主模型 Q4_K_M（2.32GB）+ mmproj-F16（812MB）。Google 开源多模态模型，欧美语系长文自然度与图文理解优异，建议 ≥8–12GB 显存。",
                Kind = "vision-model",
                SizeBytes = 2_489_894_016L + 851_251_328L,
                Target = @"vision-models\Gemma3-4B-Q4-Vision",
                ArchiveKind = "multi",
                CheckFile = "gemma-3-4b-it-Q4_K_M.gguf",
                MatchPrefixes = new[] { "gemma-3-4b-it-Q4", "gemma-3-4b-it" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "gemma-3-4b-it-Q4_K_M.gguf",
                        SizeBytes = 2_489_894_016L,
                        Url = "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/gemma-3-4b-it-Q4_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/gemma-3-4b-it-Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 851_251_328L,
                        Url = "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-gemma3-4b-q5",
                GroupId = "group-vision-gemma3",
                VariantLabel = "4B · Q5_K_M + mmproj-F16（3.43GB，高精版）",
                Name = "Gemma-3-4B-IT 视觉一体 Q5_K_M（3.43GB，Google 高精视觉）",
                Description = "主模型 Q5_K_M（2.64GB）+ mmproj-F16（812MB）。比 Q4_K_M 保留更多欧美语种与细腻措辞精度，建议 ≥8–12GB 显存。",
                Kind = "vision-model",
                SizeBytes = 2_829_698_176L + 851_251_328L,
                Target = @"vision-models\Gemma3-4B-Q5-Vision",
                ArchiveKind = "multi",
                CheckFile = "gemma-3-4b-it-Q5_K_M.gguf",
                MatchPrefixes = new[] { "gemma-3-4b-it-Q5" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "gemma-3-4b-it-Q5_K_M.gguf",
                        SizeBytes = 2_829_698_176L,
                        Url = "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/gemma-3-4b-it-Q5_K_M.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/gemma-3-4b-it-Q5_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "mmproj-F16.gguf",
                        SizeBytes = 851_251_328L,
                        Url = "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/mmproj-F16.gguf",
                        MirrorUrl = "https://modelscope.cn/models/unsloth/gemma-3-4b-it-GGUF/resolve/master/mmproj-F16.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-hunyuanocr-15-q4",
                GroupId = "group-vision-hunyuanocr",
                VariantLabel = "1B · Q4_K_M + mmproj-Q8_0（1.01GB，超轻推荐）",
                Name = "HunyuanOCR-1.5 Q4_K_M（1.01GB，截图识图/看图直译专精）",
                Description = "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：腾讯 1B 端到端 OCR 模型（主模型 339MB + mmproj-q8 699MB），百余语种识字与截图直译极快极省显存。",
                Kind = "vision-model",
                SizeBytes = 354_966_656L + 732_938_144L,
                Target = @"vision-models\HunyuanOCR-1.5-Q4",
                ArchiveKind = "multi",
                CheckFile = "HunyuanOCR.Q4_K_M.gguf",
                MatchPrefixes = new[] { "HunyuanOCR.Q4_K_M", "HunyuanOCR" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "HunyuanOCR.Q4_K_M.gguf",
                        SizeBytes = 354_966_656L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q4_K_M.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q4_K_M.gguf",
                    },
                    new()
                    {
                        FileName = "HunyuanOCR.mmproj-q8_0.gguf",
                        SizeBytes = 732_938_144L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-hunyuanocr-15-q8",
                GroupId = "group-vision-hunyuanocr",
                VariantLabel = "1B · Q8_0 + mmproj-Q8_0（1.22GB，高精度均衡）",
                Name = "HunyuanOCR-1.5 Q8_0（1.22GB，截图识图/看图直译专精）",
                Description = "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：8-bit 高精度量化（主模型 551MB + mmproj-q8 699MB），生僻字、公式与小字截图识别更稳。",
                Kind = "vision-model",
                SizeBytes = 577_949_408L + 732_938_144L,
                Target = @"vision-models\HunyuanOCR-1.5-Q8",
                ArchiveKind = "multi",
                CheckFile = "HunyuanOCR.Q8_0.gguf",
                MatchPrefixes = new[] { "HunyuanOCR.Q8_0", "HunyuanOCR-Q8_0" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "HunyuanOCR.Q8_0.gguf",
                        SizeBytes = 577_949_408L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q8_0.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.Q8_0.gguf",
                    },
                    new()
                    {
                        FileName = "HunyuanOCR.mmproj-q8_0.gguf",
                        SizeBytes = 732_938_144L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-q8_0.gguf",
                    },
                },
            },
            new()
            {
                Id = "vision-hunyuanocr-15-f16",
                GroupId = "group-vision-hunyuanocr",
                VariantLabel = "1B · F16 + mmproj-F16（1.94GB，全精度）",
                Name = "HunyuanOCR-1.5 F16（1.94GB，截图识图/看图直译专精）",
                Description = "截图识图/看图直译专精（不推荐用于纯文本润色/词典）：F16 全精度主模型（1.01GB）+ mmproj-f16（951MB），无损识别复杂表格与极小字体。",
                Kind = "vision-model",
                SizeBytes = 1_083_218_528L + 997_235_744L,
                Target = @"vision-models\HunyuanOCR-1.5-F16",
                ArchiveKind = "multi",
                CheckFile = "HunyuanOCR.F16.gguf",
                MatchPrefixes = new[] { "HunyuanOCR.F16" },
                Files = new List<ComponentFile>
                {
                    new()
                    {
                        FileName = "HunyuanOCR.F16.gguf",
                        SizeBytes = 1_083_218_528L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.F16.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.F16.gguf",
                    },
                    new()
                    {
                        FileName = "HunyuanOCR.mmproj-f16.gguf",
                        SizeBytes = 997_235_744L,
                        Url = "https://huggingface.co/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-f16.gguf",
                        MirrorUrl = "https://hf-mirror.com/prithivMLmods/HunyuanOCR-1.5-GGUF-Updated/resolve/main/HunyuanOCR.mmproj-f16.gguf",
                    },
                },
            },
        },
    };
}
