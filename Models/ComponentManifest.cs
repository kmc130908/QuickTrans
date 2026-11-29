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
    /// <summary>唯一标识，如 engine-cuda / model-qwen3-06b / ocr-ppocrv5-mobile。</summary>
    public string Id { get; set; } = "";

    /// <summary>界面显示名。</summary>
    public string Name { get; set; } = "";

    /// <summary>一句话特点说明。</summary>
    public string Description { get; set; } = "";

    /// <summary>类别：engine、model、ocr-engine 或 ocr-model。</summary>
    public string Kind { get; set; } = "model";

    /// <summary>下载总体积，用于界面提示。</summary>
    public long SizeBytes { get; set; }

    /// <summary>国际源地址（HF / GitHub / modelscope.ai）。</summary>
    public string Url { get; set; } = "";

    /// <summary>国内源地址（ModelScope / HF-Mirror / ghfast）。为空则回落主地址。</summary>
    public string MirrorUrl { get; set; } = "";

    /// <summary>下载完成后校验用，为空则跳过校验。</summary>
    public string Sha256 { get; set; } = "";

    /// <summary>解压或存放目标子目录（相对于软件根目录），如 engine、models、ocr-engine、ocr-models\ppocr-v5-mobile。</summary>
    public string Target { get; set; } = "";

    /// <summary>压缩格式：zip、none（单文件）或 multi（多文件套装）。</summary>
    public string ArchiveKind { get; set; } = "zip";

    /// <summary>装好后应存在的文件名，用于判断是否已安装。</summary>
    public string CheckFile { get; set; } = "";

    /// <summary>模型文件名匹配前缀：只要 models 目录（或外部模型）中存在同系列 .gguf，也识别为已安装。</summary>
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
        "https://github.com/kmc130908/QuickTrans/releases/download/v2.4.0";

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
        Version = "3",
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

            // ==================== 离线翻译模型（按轻量 -> 专用 -> 全能高精排列） ====================
            new()
            {
                Id = "model-qwen3-06b",
                Name = "Qwen3-0.6B（378MB，最轻快）",
                Description = "Q4_K_M 量化。体积最小、首字响应极快，显存/内存门槛最低，适合轻度划词与低配 CPU 电脑看大意。",
                Kind = "model",
                SizeBytes = 396_705_472L,
                Url = "https://huggingface.co/unsloth/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3-0.6B-GGUF/resolve/master/Qwen3-0.6B-Q4_K_M.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "Qwen3-0.6B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3-0.6B" },
            },
            new()
            {
                Id = "model-plamo3-08b",
                Name = "PLaMo-3-Translate-0.8B（547MB，日英专精轻量版）",
                Description = "Q4_K_M 量化（PFN 专用翻译模型）。对日语口语、技术文档与英互译自然流畅，轻巧省资源。",
                Kind = "model",
                SizeBytes = 573_126_848L,
                Url = "https://huggingface.co/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/pfnet/plamo-3-translate-0.8b-GGUF/resolve/main/plamo-3-translate-0.8b-Q4_K_M.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "plamo-3-translate-0.8b-Q4_K_M.gguf",
                MatchPrefixes = new[] { "plamo-3-translate-0.8b" },
            },
            new()
            {
                Id = "model-qwen3-17b",
                Name = "Qwen3-1.7B（1.03GB，综合推荐）",
                Description = "Q4_K_M 量化。兼顾多语种互译、单词词典解析、文本润色与代码/术语解释，综合性价比高。",
                Kind = "model",
                SizeBytes = 1_107_409_472L,
                Url = "https://huggingface.co/unsloth/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3-1.7B-GGUF/resolve/master/Qwen3-1.7B-Q4_K_M.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "Qwen3-1.7B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Qwen3-1.7B" },
            },
            new()
            {
                Id = "model-hymt2-18b",
                Name = "Hy-MT2-1.8B（1.06GB，中英专精稳健）",
                Description = "专用机器翻译架构，中英长难句准确稳定、不乱输出解释废话且无繁体误转风险（本项目自行量化发布）。",
                Kind = "model",
                SizeBytes = 1_133_080_448L,
                Url = $"{RepoBase}/Hy-MT2-1.8B-Q4_K_M.gguf",
                MirrorUrl = $"https://ghfast.top/{RepoBase}/Hy-MT2-1.8B-Q4_K_M.gguf",
                Sha256 = "DC5F44FCF1FA496EE7AD725982C0C8C553A4DE00259B53AF84C4B89FB0C06699",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "Hy-MT2-1.8B-Q4_K_M.gguf",
                MatchPrefixes = new[] { "Hy-MT2-1.8B", "HY-MT1.5-1.8B", "HY-MT-1.8B" },
            },
            new()
            {
                Id = "model-sakura-15b-q5ks",
                Name = "Sakura-1.5B-v1.0 Q5_K_S（1.17GB，轻小说/Galgame 日译中）",
                Description = "二次元与日系小说专精微调（基于 Qwen2.5-1.5B），日译中人称代词与语气还原地道；Q5KS 兼顾体积与精度。",
                Kind = "model",
                SizeBytes = 1_259_173_504L,
                Url = "https://huggingface.co/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                MirrorUrl = "https://hf-mirror.com/shing3232/Sakura-1.5B-Qwen2.5-v1.0-GGUF-IMX/resolve/main/sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "sakura-1.5b-qwen2.5-v1.0-Q5KS.gguf",
                MatchPrefixes = new[] { "sakura-1.5b-qwen2.5-v1.0-q5ks", "sakura-1.5b-qwen2.5-v1.0-q5_k_s" },
            },
            new()
            {
                Id = "model-plamo3-2b",
                Name = "PLaMo-3-Translate-2B（1.68GB，日英高精专精）",
                Description = "Q4_K_M 量化，支持 53 种语言。在日语复杂从句、敬语及英日互译准确度上明显优于 0.8B 轻量版。",
                Kind = "model",
                SizeBytes = 1_807_203_040L,
                Url = "https://huggingface.co/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/pfnet/plamo-3-translate-2b-GGUF/resolve/main/plamo-3-translate-2b-Q4_K_M.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "plamo-3-translate-2b-Q4_K_M.gguf",
                MatchPrefixes = new[] { "plamo-3-translate-2b" },
            },
            new()
            {
                Id = "model-translategemma-4b",
                Name = "TranslateGemma-4B-IT（2.32GB，Google 开源多语专精）",
                Description = "Q4_K_M 量化（基于 Gemma 3 架构，覆盖 55 种语言）。欧美语系、长段落上下文连贯性与多语互译质量出色。",
                Kind = "model",
                SizeBytes = 2_489_909_760L,
                Url = "https://huggingface.co/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf",
                MirrorUrl = "https://hf-mirror.com/mradermacher/translategemma-4b-it-GGUF/resolve/main/translategemma-4b-it.Q4_K_M.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "translategemma-4b-it.Q4_K_M.gguf",
                MatchPrefixes = new[] { "translategemma-4b" },
            },
            new()
            {
                Id = "model-qwen35-4b",
                Name = "Qwen3.5-4B UD-Q4_K_XL（2.71GB，旗舰全能）",
                Description = "Unsloth 动态高精度 4-bit 量化。翻译信达雅、术语解释/润色/词典全能，适合追求最高离线质量（推荐 ≥4GB 显存）。",
                Kind = "model",
                SizeBytes = 2_912_109_728L,
                Url = "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                MirrorUrl = "https://modelscope.cn/models/unsloth/Qwen3.5-4B-GGUF/resolve/master/Qwen3.5-4B-UD-Q4_K_XL.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "Qwen3.5-4B-UD-Q4_K_XL.gguf",
                MatchPrefixes = new[] { "Qwen3.5-4B" },
            },
            new()
            {
                Id = "model-sakura-15b-fp16",
                Name = "Sakura-1.5B-v1.0 FP16（3.32GB，日译中无损原精度）",
                Description = "半精度无损 GGUF（基于 Qwen2.5-1.5B）。日译中完全保留原模型精度，适合追求轻小说/ACG 极佳文风且显存充裕的场景。",
                Kind = "model",
                SizeBytes = 3_560_416_256L,
                Url = "https://huggingface.co/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                MirrorUrl = "https://hf-mirror.com/SakuraLLM/Sakura-1.5B-Qwen2.5-v1.0-GGUF/resolve/main/sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                Target = "models",
                ArchiveKind = "none",
                CheckFile = "sakura-1.5b-qwen2.5-v1.0-fp16.gguf",
                MatchPrefixes = new[] { "sakura-1.5b-qwen2.5-v1.0-fp16" },
            },

            // ==================== 视觉翻译一体模型（含 mmproj，免独立 OCR，单次请求看图直译） ====================
            new()
            {
                Id = "vision-qwen35-08b",
                Name = "Qwen3.5-0.8B 视觉一体（703MB，极轻入门）",
                Description = "包含主模型 Q4_K_M（508MB）+ mmproj-F16（195MB）。体积最小、显存门槛最低（约 1GB），普通清晰截图可直接识别并翻译。",
                Kind = "vision-model",
                SizeBytes = 532_517_120L + 204_987_232L,
                Target = @"models\Qwen3.5-0.8B-Vision",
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
                Id = "vision-qwen3-vl-2b",
                Name = "Qwen3-VL-2B-Instruct 视觉一体（1.45GB，视觉专精轻量）",
                Description = "包含主模型 Q4_K_M（1.03GB）+ 专版 mmproj-Q8_0（424MB）。OCR 字符定位与小字识别稳健，体积克制，纯翻译文风略逊于 Qwen3.5。",
                Kind = "vision-model",
                SizeBytes = 1_107_409_952L + 445_053_216L,
                Target = @"models\Qwen3-VL-2B-Vision",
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
                Id = "vision-qwen35-2b",
                Name = "Qwen3.5-2B 视觉一体（1.82GB，轻量主力推荐）",
                Description = "包含主模型 Q4_K_M（1.19GB）+ mmproj-F16（637MB）。显存占用比 4B 版省近一半，兼具精准多语 OCR 与自然流畅的划词翻译体验。",
                Kind = "vision-model",
                SizeBytes = 1_280_835_840L + 668_227_264L,
                Target = @"models\Qwen3.5-2B-Vision",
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
                Id = "vision-qwen35-4b",
                Name = "Qwen3.5-4B UD-Q4_K_XL 视觉一体（3.34GB，旗舰全能）",
                Description = "包含主模型 UD-Q4_K_XL（2.71GB）+ mmproj-F16（641MB）。复杂艺术字、小字密集排版识别与中英日多语信达雅翻译兼得，推荐 ≥6GB 显存。",
                Kind = "vision-model",
                SizeBytes = 2_912_109_728L + 672_423_616L,
                Target = @"models\Qwen3.5-4B-Vision",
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

            // ==================== 外置离线高精度 OCR（按需拉起 + 闲置退出，日常 0 内存） ====================
            new()
            {
                Id = "ocr-engine",
                Name = "离线 OCR 推理子进程（ONNX Runtime CPU）",
                Description = "独立外置进程（约 4.7MB 压缩包），关闭内存池累积以压低峰值 RAM，用完自动退出不占日常内存。",
                Kind = "ocr-engine",
                SizeBytes = 4_939_973L,
                Url = $"{OcrEngineRepoBase}/ocr-engine.zip",
                MirrorUrl = $"https://ghfast.top/{OcrEngineRepoBase}/ocr-engine.zip",
                Sha256 = "7C286A4A2A2B14D1D2C65856524C431B1B5D85D55B906BCD4100593275FB4E38",
                Target = "ocr-engine",
                ArchiveKind = "zip",
                CheckFile = "QuickTrans.OcrWorker.exe",
            },
            new()
            {
                Id = "ocr-ppocrv5-mobile",
                Name = "PP-OCRv5 均衡版（det + rec + cls 方向分类，21MB）",
                Description = "阿里魔搭直连。含检测、中英日识别与方向分类（支持竖排与 180° 倒置字），实测仅 ~58MB 私有内存，对艺术字/Emoji/小单字表现极佳。",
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
                Name = "PP-OCRv5 高精混搭版（mobile_det + server_rec + cls，86MB）",
                Description = "用轻量检测搭配高精度 Server 识别网络，复杂字体、花体艺术字与生僻字更准，同时避开 server_det 的高内存膨胀。",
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
        },
    };
}
