using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using Windows.Globalization;
using Windows.Graphics.Imaging;
using Windows.Media.Ocr;

namespace QuickTrans.Services;

/// <summary>
/// 截图 OCR，用 Windows 自带的识别引擎：不需要额外模型，不占显存，
/// 只有真正识别时才加载语言包（约 100ms），之后进程内缓存复用。
/// </summary>
public static class OcrService
{
    private static OcrEngine? _engine;
    private static OcrEngine? _enEngine;
    private static readonly object Gate = new();

    public sealed record OcrPreprocessStats(
        int TrimmedFragments,
        int MaskedIcons,
        int PaddingPx,
        int NormalComponents,
        int CandidateIcons,
        bool FallbackUsed,
        double TypicalCharHeight = 0,
        int ForegroundHeight = 0,
        int ForegroundX = 0,
        int ForegroundY = 0,
        int ForegroundWidth = 0);

    /// <summary>系统当前可用的 OCR 语言。</summary>
    public static IReadOnlyList<string> AvailableLanguages
    {
        get
        {
            try
            {
                return OcrEngine.AvailableRecognizerLanguages
                    .Select(l => l.LanguageTag)
                    .ToList();
            }
            catch
            {
                return Array.Empty<string>();
            }
        }
    }

    private static OcrEngine? ResolveEngine()
    {
        lock (Gate)
        {
            if (_engine != null) return _engine;

            foreach (var tag in new[] { "zh-Hans-CN", "zh-Hans", "zh-CN", "en-US" })
            {
                try
                {
                    var lang = new Language(tag);
                    if (!OcrEngine.IsLanguageSupported(lang)) continue;
                    _engine = OcrEngine.TryCreateFromLanguage(lang);
                    if (_engine != null) return _engine;
                }
                catch { /* 某个语言标签不合法，继续试下一个 */ }
            }

            try { _engine = OcrEngine.TryCreateFromUserProfileLanguages(); }
            catch { /* 用户配置也拿不到 */ }

            return _engine;
        }
    }

    private static OcrEngine? ResolveEnglishEngine()
    {
        lock (Gate)
        {
            if (_enEngine != null) return _enEngine;
            foreach (var tag in new[] { "en-US", "en-GB" })
            {
                try
                {
                    var lang = new Language(tag);
                    if (!OcrEngine.IsLanguageSupported(lang)) continue;
                    _enEngine = OcrEngine.TryCreateFromLanguage(lang);
                    if (_enEngine != null) return _enEngine;
                }
                catch { }
            }
            return null;
        }
    }

    /// <summary>截取屏幕指定物理区域位图（调用方负责释放）。</summary>
    public static Bitmap CaptureRegionBitmap(int x, int y, int width, int height)
    {
        var bmp = new Bitmap(width, height, PixelFormat.Format32bppArgb);
        using var g = Graphics.FromImage(bmp);
        g.CopyFromScreen(x, y, 0, 0, new Size(width, height), CopyPixelOperation.SourceCopy);
        return bmp;
    }

    /// <summary>将截图等比缩放（最长边不超过 1600px）并编码为 PNG Data URL，供本地视觉模型直连使用。</summary>
    public static string EncodeBitmapToPngDataUrl(Bitmap bmp, int maxSide = 1600)
    {
        Bitmap source = bmp;
        Bitmap? resized = null;
        if (Math.Max(bmp.Width, bmp.Height) > maxSide)
        {
            var scale = (double)maxSide / Math.Max(bmp.Width, bmp.Height);
            var nw = Math.Max(1, (int)Math.Round(bmp.Width * scale));
            var nh = Math.Max(1, (int)Math.Round(bmp.Height * scale));
            resized = new Bitmap(nw, nh, PixelFormat.Format32bppArgb);
            using var g = Graphics.FromImage(resized);
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.HighQuality;
            g.DrawImage(bmp, 0, 0, nw, nh);
            source = resized;
        }

        try
        {
            using var ms = new MemoryStream();
            source.Save(ms, ImageFormat.Png);
            return "data:image/png;base64," + Convert.ToBase64String(ms.ToArray());
        }
        finally
        {
            resized?.Dispose();
        }
    }

    /// <summary>按配置的 OCR 引擎策略识别位图（system / smart / offline），全程在后台线程执行，绝不阻塞 UI 拖动。</summary>
    public static Task<(bool Ok, string Text, string Error, bool UsedOffline)> RecognizeBitmapWithPolicyAsync(
        Bitmap bmp,
        QuickTrans.Models.AppConfig cfg,
        bool forceOffline = false,
        CancellationToken ct = default)
    {
        return Task.Run(async () =>
        {
            var baseDir = AppContext.BaseDirectory;
            var mode = cfg.OcrEngineMode?.ToLowerInvariant() ?? "system";

            if (forceOffline || mode == "offline")
            {
                var off = await OfflineOcrClient.RecognizeBitmapAsync(bmp, baseDir, cfg, ct).ConfigureAwait(false);
                return (off.Ok, off.Text, off.Error, UsedOffline: true);
            }

            var (ok, text, error, _) = await RecognizeBitmapWithStatsAsync(bmp, enablePreprocess: true).ConfigureAwait(false);
            if (ok)
                return (true, text, "", UsedOffline: false);

            if (mode == "smart" && OfflineOcrClient.IsReady(baseDir, cfg))
            {
                var off = await OfflineOcrClient.RecognizeBitmapAsync(bmp, baseDir, cfg, ct).ConfigureAwait(false);
                if (off.Ok)
                    return (true, off.Text, "", UsedOffline: true);
                return (false, "", off.Error, UsedOffline: true);
            }

            return (false, "", error, UsedOffline: false);
        }, ct);
    }

    /// <summary>极速纯 OCR 识别位图（不走视觉大模型），若 offline 模式未就绪自动降级 Windows 系统 OCR。</summary>
    public static Task<(bool Ok, string Text, string EngineLabel, string Error)> RecognizeBitmapFastAsync(
        Bitmap bmp,
        QuickTrans.Models.AppConfig cfg,
        CancellationToken ct = default)
    {
        return Task.Run(async () =>
        {
            var baseDir = AppContext.BaseDirectory;
            var mode = cfg.OcrEngineMode?.ToLowerInvariant() ?? "system";
            bool offlineReady = OfflineOcrClient.IsReady(baseDir, cfg);

            if (mode == "offline")
            {
                if (offlineReady)
                {
                    var off = await OfflineOcrClient.RecognizeBitmapAsync(bmp, baseDir, cfg, ct).ConfigureAwait(false);
                    return (off.Ok, off.Text, "Offline OCR", off.Error);
                }
                var sysFallback = await RecognizeBitmapWithStatsAsync(bmp, enablePreprocess: true).ConfigureAwait(false);
                return (sysFallback.Ok, sysFallback.Text, "Windows OCR", sysFallback.Error);
            }

            var (ok, text, error, _) = await RecognizeBitmapWithStatsAsync(bmp, enablePreprocess: true).ConfigureAwait(false);
            if (ok)
                return (true, text, "Windows OCR", "");

            if (mode == "smart" && offlineReady)
            {
                var off = await OfflineOcrClient.RecognizeBitmapAsync(bmp, baseDir, cfg, ct).ConfigureAwait(false);
                if (off.Ok)
                    return (true, off.Text, "Offline OCR", "");
                return (false, "", "Offline OCR", off.Error);
            }

            return (false, "", "Windows OCR", error);
        }, ct);
    }

    /// <summary>识别屏幕上指定区域，返回识别到的文字。</summary>
    public static async Task<(bool Ok, string Text, string Error)> RecognizeRegionAsync(
        int x, int y, int width, int height)
    {
        if (width < 4 || height < 4)
            return (false, "", "选区太小");

        if (ResolveEngine() == null)
            return (false, "", "系统没有可用的 OCR 语言包。到「设置 → 时间和语言 → 语言」里给中文安装「光学字符识别」组件。");

        Bitmap src;
        try
        {
            src = CaptureRegionBitmap(x, y, width, height);
        }
        catch (Exception ex)
        {
            return (false, "", "截屏失败：" + ex.Message);
        }

        using (src)
        {
            var (ok, text, error, _) = await RecognizeBitmapWithStatsAsync(src, enablePreprocess: true);
            return (ok, text, error);
        }
    }

    /// <summary>直接对位图执行带预处理的 OCR（供外部/测试复用）。</summary>
    public static Task<(bool Ok, string Text, string Error, OcrPreprocessStats Stats)> RecognizeBitmapWithStatsAsync(
        Bitmap src, bool enablePreprocess = true)
        => RecognizeInternalAsync(src, enablePreprocess);

    private static async Task<(bool Ok, string Text, string Error, OcrPreprocessStats Stats)> RecognizeInternalAsync(
        Bitmap src, bool enablePreprocess)
    {
        var engine = ResolveEngine();
        if (engine == null)
            return (false, "", "系统没有可用的 OCR 语言包。到「设置 → 时间和语言 → 语言」里给中文安装「光学字符识别」组件。",
                new OcrPreprocessStats(0, 0, 0, 0, 0, false));

        var maxDim = (int)OcrEngine.MaxImageDimension;
        if (!enablePreprocess)
        {
            try
            {
                using var sb = ScaleToSoftwareBitmap(src, maxDim);
                var text = await RunEngineAsync(engine, sb);
                var rawStats = new OcrPreprocessStats(0, 0, 0, 0, 0, false);
                return text.Length == 0
                    ? (false, "", "没有识别到文字，换个区域或放大一点再试", rawStats)
                    : (true, text, "", rawStats);
            }
            catch (Exception ex)
            {
                return (false, "", "识别出错：" + ex.Message, new OcrPreprocessStats(0, 0, 0, 0, 0, false));
            }
        }

        try
        {
            var (cleanedBmp, bgColor, stats) = PreprocessBitmap(src);
            using (cleanedBmp)
            {
                var usedStats = stats;
                string text;

                // 特大单字/大字号（如 200px+ 大号“你”）：Windows OCR 把 >150px 笔画当成图形直接漏掉，
                // 先归一化缩放到 ~52px 字高再补宽留白，不走默认 2 倍放大。
                var targetGlyphH = Math.Max(stats.TypicalCharHeight, stats.ForegroundHeight > 0 && stats.NormalComponents <= 5 ? stats.ForegroundHeight : 0);
                if (targetGlyphH > 96)
                {
                    using var normBmp = NormalizeGlyphHeightBitmap(cleanedBmp, bgColor, targetHeightPx: 52.0, currentGlyphH: targetGlyphH, padPx: 44);
                    using var sbNorm = ToSoftwareBitmap(normBmp);
                    text = CleanOcrLines(await RunEngineAsync(engine, sbNorm));
                    if (text.Length > 0)
                        text = await CrossCheckEnglishAsync(engine, sbNorm, text);
                }
                else
                {
                    using var paddedBmp = PadBitmap(cleanedBmp, bgColor, stats.PaddingPx);
                    using var sb = ScaleToSoftwareBitmap(paddedBmp, maxDim);
                    text = CleanOcrLines(await RunEngineAsync(engine, sb));
                    if (text.Length > 0)
                        text = await CrossCheckEnglishAsync(engine, sb, text);
                }

                // 极小选区 / 特大单字 / 单个孤立中英文字符兜底：
                // Windows OCR 对“单字成行”经常直接返回空（甚至误判为 "0"），
                // 提取前景紧致区域缩小/放大到 ~46px 字高并水平排成 3 个副本送识别，再取多数一致结果。
                var looksLikeSingleGlyphJunk = targetGlyphH > 96 && text.Length <= 1 && (text.Length == 0 || char.IsDigit(text[0]));
                if ((text.Length == 0 || looksLikeSingleGlyphJunk)
                    && stats.ForegroundWidth > 0 && stats.ForegroundHeight > 0)
                {
                    var repText = await RecognizeRepeatedSingleGlyphAsync(cleanedBmp, bgColor, stats, engine);
                    if (!string.IsNullOrEmpty(repText))
                    {
                        text = repText;
                        usedStats = usedStats with { FallbackUsed = true };
                    }
                    else if (text.Length == 0)
                    {
                        var refH = Math.Max(12.0, Math.Min(stats.ForegroundHeight, Math.Max(stats.TypicalCharHeight, 12.0)));
                        using var normRetry = NormalizeGlyphHeightBitmap(cleanedBmp, bgColor, targetHeightPx: 48.0, currentGlyphH: refH, padPx: 44);
                        using var sbRetry = ToSoftwareBitmap(normRetry);
                        text = CleanOcrLines(await RunEngineAsync(engine, sbRetry));
                        if (text.Length == 0)
                        {
                            var enEngine = ResolveEnglishEngine();
                            if (enEngine != null && !ReferenceEquals(enEngine, engine))
                                text = CleanOcrLines(await RunEngineAsync(enEngine, sbRetry));
                        }
                        usedStats = usedStats with { FallbackUsed = true };
                    }
                }

                // 兜底：若清理擦除后仍未识别出任何文字，回退到“只补留白未擦除”的原图再试一次
                if (text.Length == 0 && (stats.TrimmedFragments > 0 || stats.MaskedIcons > 0))
                {
                    using var rawPadded = PadBitmap(src, bgColor, Math.Max(stats.PaddingPx, 28));
                    using var rawSb = ScaleToSoftwareBitmap(rawPadded, maxDim);
                    text = CleanOcrLines(await RunEngineAsync(engine, rawSb));
                    usedStats = usedStats with { FallbackUsed = true };
                }

                if (text.Length > 0)
                    return (true, text, "", usedStats);

                return (false, "", "没有识别到文字，换个区域或放大一点再试", usedStats);
            }
        }
        catch (Exception ex)
        {
            return (false, "", "识别出错：" + ex.Message, new OcrPreprocessStats(0, 0, 0, 0, 0, false));
        }
    }

    private static async Task<string> RunEngineAsync(OcrEngine engine, SoftwareBitmap bitmap)
    {
        var result = await engine.RecognizeAsync(bitmap);
        var lines = result.Lines
            .Select(l => l.Text.Trim())
            .Where(t => t.Length > 0);
        return string.Join(Environment.NewLine, lines).Trim();
    }

    /// <summary>
    /// 清洗边角残缺笔画被 OCR 误认出的孤立半边括号/引文符号（如半个“到”被认成“」 美食”）：
    /// 只有当整行中不存在与之配对的另一半括号时才剥除。
    /// </summary>
    public static string CleanOcrLines(string raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return "";

        (char Close, char Open)[] closeToOpen =
        {
            ('」', '「'), ('』', '『'), ('】', '【'), ('）', '（'),
            (')', '('), (']', '['), ('》', '《'), ('〉', '〈'),
            ('›', '‹'), ('»', '«'), ('〕', '〔'), ('｝', '｛'), ('}', '{'),
        };

        var lines = raw.Split(new[] { "\r\n", "\n" }, StringSplitOptions.None);
        var cleaned = new List<string>(lines.Length);

        foreach (var lineRaw in lines)
        {
            var s = lineRaw.Trim();
            while (s.Length > 0)
            {
                var first = s[0];
                var stripped = false;
                foreach (var (cl, op) in closeToOpen)
                {
                    if (first == cl && !s.Contains(op))
                    {
                        s = s[1..].TrimStart();
                        stripped = true;
                        break;
                    }
                }
                if (!stripped) break;
            }

            while (s.Length > 0)
            {
                var last = s[^1];
                var stripped = false;
                foreach (var (cl, op) in closeToOpen)
                {
                    if (last == op && !s.Contains(cl))
                    {
                        s = s[..^1].TrimEnd();
                        stripped = true;
                        break;
                    }
                }
                if (!stripped) break;
            }

            if (s.Length > 0) cleaned.Add(s);
        }

        return string.Join(Environment.NewLine, cleaned).Trim();
    }

    private sealed class ComponentStats
    {
        public int Id;
        public int MinX;
        public int MaxX;
        public int MinY;
        public int MaxY;
        public int Area;
        public bool TouchesLeft;
        public bool TouchesRight;
        public bool TouchesTop;
        public bool TouchesBottom;
        public int SaturatedPixels;
        public readonly int[] HueSectors = new int[12];
        public int InteriorSaturatedPixels;
        public readonly int[] InteriorHueSectors = new int[12];
        public int DominantHueSector = -1;
        public int MaxHueSpread;

        public int Width => MaxX - MinX + 1;
        public int Height => MaxY - MinY + 1;
        public double FillRatio => Area / (double)Math.Max(1, Width * Height);
        public double SaturatedRatio => SaturatedPixels / (double)Math.Max(1, Area);
    }

    /// <summary>
    /// OCR 前图像净化：
    /// 1) 估计边缘主背景色；
    /// 2) 擦除贴着裁剪边界被切断的残缺笔画碎片；
    /// 3) 在“彩色艺术字保护”前提下，遮罩多色相饱和小图标 / Emoji；
    /// 4) 计算四周自动背景留白大小。
    /// </summary>
    internal static (Bitmap Cleaned, Color Background, OcrPreprocessStats Stats) PreprocessBitmap(Bitmap src)
    {
        var w = src.Width;
        var h = src.Height;
        var clone = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(clone))
            g.DrawImageUnscaled(src, 0, 0);

        if (w < 8 || h < 8)
            return (clone, Color.White, new OcrPreprocessStats(0, 0, 14, 0, 0, false));

        var rect = new Rectangle(0, 0, w, h);
        var data = clone.LockBits(rect, ImageLockMode.ReadWrite, PixelFormat.Format32bppArgb);
        try
        {
            var stride = Math.Abs(data.Stride);
            var buffer = new byte[stride * h];
            Marshal.Copy(data.Scan0, buffer, 0, buffer.Length);

            var bg = EstimateBackground(buffer, w, h, stride);
            var totalPixels = w * h;
            var fg = new bool[totalPixels];
            var totalFgArea = 0;

            for (var y = 0; y < h; y++)
            {
                var rowOff = y * stride;
                var idxOff = y * w;
                for (var x = 0; x < w; x++)
                {
                    var p = rowOff + x * 4;
                    var b = buffer[p];
                    var gCh = buffer[p + 1];
                    var r = buffer[p + 2];
                    if (IsForeground(r, gCh, b, bg))
                    {
                        fg[idxOff + x] = true;
                        totalFgArea++;
                    }
                }
            }

            if (totalFgArea == 0)
                return (clone, bg, new OcrPreprocessStats(0, 0, 16, 0, 0, false));

            var (labels, components) = ExtractComponents(buffer, fg, w, h, stride);
            var typicalH = EstimateTypicalCharHeight(components, h);
            var pad = Math.Clamp((int)Math.Round(typicalH * 0.9), 14, 28);

            var trimmedIds = new HashSet<int>();
            if (components.Count >= 2)
            {
                foreach (var c in components)
                {
                    if (IsEdgeClippedFragment(c, typicalH, totalFgArea))
                        trimmedIds.Add(c.Id);
                }
            }

            var candidateIcons = new List<ComponentStats>();
            var normalTextComponents = new List<ComponentStats>();

            foreach (var c in components)
            {
                if (trimmedIds.Contains(c.Id)) continue;
                AnalyzeHueProfile(c);

                if (IsMultiColorIconCandidate(c, typicalH))
                {
                    candidateIcons.Add(c);
                }
                else if (c.Area >= 8)
                {
                    normalTextComponents.Add(c);
                }
            }

            // 把紧挨在一起的紧凑多色部件簇（例如被白线斜切的破图图标：灰框 + 蓝云 + 绿山）合并视为 1 个图标候选
            var clusterGroups = ExtractOverlappingIconClusters(normalTextComponents, typicalH, out var clusteredMemberIds);
            if (clusteredMemberIds.Count > 0)
                normalTextComponents.RemoveAll(c => clusteredMemberIds.Contains(c.Id));

            // 彩色艺术字保护（两重判断）：
            // 1) 只有当存在足够正常字块锚点且多色候选占少数时才考虑遮罩；
            // 2) 若正常字块本身已呈现多种不同主色相（如彩虹字、水平渐变艺术字），整段大概率是彩色艺术字，完全跳过图标遮罩。
            var normalTextCount = normalTextComponents.Count;
            var hasRainbowText = HasDistinctTextHues(normalTextComponents);
            var candidateGroupCount = candidateIcons.Count + clusterGroups.Count;
            var maskIconIds = new HashSet<int>();
            var confirmedIcons = new List<ComponentStats>();
            if (!hasRainbowText
                && candidateGroupCount > 0
                && normalTextCount >= 2
                && candidateGroupCount <= Math.Max(1, (int)Math.Floor(normalTextCount * 0.45)))
            {
                foreach (var ic in candidateIcons)
                {
                    maskIconIds.Add(ic.Id);
                    confirmedIcons.Add(ic);
                }
                foreach (var (members, mergedBox) in clusterGroups)
                {
                    foreach (var m in members)
                        maskIconIds.Add(m.Id);
                    confirmedIcons.Add(mergedBox);
                }
            }

            if (trimmedIds.Count > 0 || confirmedIcons.Count > 0)
            {
                EraseMaskedComponents(buffer, labels, components, trimmedIds, maskIconIds, confirmedIcons, bg, w, h, stride);
                Marshal.Copy(buffer, 0, data.Scan0, buffer.Length);
            }

            var fgMinX = w;
            var fgMaxX = -1;
            var fgMinY = h;
            var fgMaxY = -1;
            foreach (var c in components)
            {
                if (trimmedIds.Contains(c.Id) || maskIconIds.Contains(c.Id)) continue;
                if (c.MinX < fgMinX) fgMinX = c.MinX;
                if (c.MaxX > fgMaxX) fgMaxX = c.MaxX;
                if (c.MinY < fgMinY) fgMinY = c.MinY;
                if (c.MaxY > fgMaxY) fgMaxY = c.MaxY;
            }
            var fgWidth = fgMaxX >= fgMinX ? (fgMaxX - fgMinX + 1) : 0;
            var fgHeight = fgMaxY >= fgMinY ? (fgMaxY - fgMinY + 1) : 0;

            return (
                clone,
                bg,
                new OcrPreprocessStats(
                    trimmedIds.Count,
                    confirmedIcons.Count,
                    pad,
                    normalTextCount,
                    candidateGroupCount,
                    false,
                    typicalH,
                    fgHeight,
                    fgHeight > 0 ? fgMinX : 0,
                    fgHeight > 0 ? fgMinY : 0,
                    fgWidth));
        }
        finally
        {
            clone.UnlockBits(data);
        }
    }

    private static bool IsForeground(int r, int g, int b, Color bg)
    {
        var dr = Math.Abs(r - bg.R);
        var dg = Math.Abs(g - bg.G);
        var db = Math.Abs(b - bg.B);
        var maxDiff = Math.Max(dr, Math.Max(dg, db));
        if (maxDiff > 28) return true;
        return dr * dr + dg * dg + db * db > 36 * 36;
    }

    private static Color EstimateBackground(byte[] buffer, int w, int h, int stride)
    {
        var counts = new int[4096];
        var sumR = new long[4096];
        var sumG = new long[4096];
        var sumB = new long[4096];

        void Sample(int x, int y)
        {
            var p = y * stride + x * 4;
            var b = buffer[p];
            var g = buffer[p + 1];
            var r = buffer[p + 2];
            var bucket = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4);
            counts[bucket]++;
            sumR[bucket] += r;
            sumG[bucket] += g;
            sumB[bucket] += b;
        }

        var stepX = Math.Max(1, w / 240);
        var stepY = Math.Max(1, h / 160);
        for (var x = 0; x < w; x += stepX)
        {
            Sample(x, 0);
            if (h > 2) Sample(x, 1);
            if (h > 1) Sample(x, h - 1);
            if (h > 3) Sample(x, h - 2);
        }
        for (var y = 0; y < h; y += stepY)
        {
            Sample(0, y);
            if (w > 2) Sample(1, y);
            if (w > 1) Sample(w - 1, y);
            if (w > 3) Sample(w - 2, y);
        }

        var bestBucket = 0;
        var bestCount = -1;
        for (var i = 0; i < 4096; i++)
        {
            if (counts[i] > bestCount)
            {
                bestCount = counts[i];
                bestBucket = i;
            }
        }

        if (bestCount <= 0) return Color.White;
        return Color.FromArgb(
            (int)(sumR[bestBucket] / bestCount),
            (int)(sumG[bestBucket] / bestCount),
            (int)(sumB[bestBucket] / bestCount));
    }

    private static (int[] Labels, List<ComponentStats> Components) ExtractComponents(
        byte[] buffer, bool[] fg, int w, int h, int stride)
    {
        var total = w * h;
        var labels = new int[total];
        var queue = new int[total];
        var components = new List<ComponentStats>();
        var nextId = 1;

        for (var startIdx = 0; startIdx < total; startIdx++)
        {
            if (!fg[startIdx] || labels[startIdx] != 0) continue;

            var id = nextId++;
            var sy = startIdx / w;
            var sx = startIdx - sy * w;
            var stats = new ComponentStats
            {
                Id = id,
                MinX = sx,
                MaxX = sx,
                MinY = sy,
                MaxY = sy,
            };

            var head = 0;
            var tail = 0;
            queue[tail++] = startIdx;
            labels[startIdx] = id;

            while (head < tail)
            {
                var idx = queue[head++];
                var cy = idx / w;
                var cx = idx - cy * w;

                stats.Area++;
                if (cx < stats.MinX) stats.MinX = cx;
                if (cx > stats.MaxX) stats.MaxX = cx;
                if (cy < stats.MinY) stats.MinY = cy;
                if (cy > stats.MaxY) stats.MaxY = cy;
                if (cx == 0) stats.TouchesLeft = true;
                if (cx == w - 1) stats.TouchesRight = true;
                if (cy == 0) stats.TouchesTop = true;
                if (cy == h - 1) stats.TouchesBottom = true;

                var p = cy * stride + cx * 4;
                AccumulateHueStats(stats, buffer[p + 2], buffer[p + 1], buffer[p]);
                // 水平内部像素（左右均为前景）：免疫 ClearType 左右亚像素彩边导致的假多色扩散
                if (cx > 0 && cx < w - 1 && fg[idx - 1] && fg[idx + 1])
                    AccumulateInteriorHueStats(stats, buffer[p + 2], buffer[p + 1], buffer[p]);

                for (var dy = -1; dy <= 1; dy++)
                {
                    var ny = cy + dy;
                    if (ny < 0 || ny >= h) continue;
                    for (var dx = -1; dx <= 1; dx++)
                    {
                        if (dx == 0 && dy == 0) continue;
                        var nx = cx + dx;
                        if (nx < 0 || nx >= w) continue;
                        var nIdx = ny * w + nx;
                        if (fg[nIdx] && labels[nIdx] == 0)
                        {
                            labels[nIdx] = id;
                            queue[tail++] = nIdx;
                        }
                    }
                }
            }

            components.Add(stats);
        }

        return (labels, components);
    }

    private static int ComputeHueSector(int r, int g, int b, int maxMinLimit, int minDelta, double minSat)
    {
        var max = Math.Max(r, Math.Max(g, b));
        var min = Math.Min(r, Math.Min(g, b));
        var delta = max - min;
        if (max < 45 || min > maxMinLimit || delta < minDelta || delta <= 0) return -1;

        var sat = delta / (double)max;
        if (sat < minSat) return -1;

        double hDeg;
        if (max == r)
            hDeg = 60.0 * (((g - b) / (double)delta) % 6.0);
        else if (max == g)
            hDeg = 60.0 * ((b - r) / (double)delta + 2.0);
        else
            hDeg = 60.0 * ((r - g) / (double)delta + 4.0);

        if (hDeg < 0) hDeg += 360.0;
        return Math.Clamp((int)(hDeg / 30.0), 0, 11);
    }

    private static void AccumulateHueStats(ComponentStats stats, int r, int g, int b)
    {
        var sector = ComputeHueSector(r, g, b, maxMinLimit: 228, minDelta: 1, minSat: 0.24);
        if (sector < 0) return;

        stats.SaturatedPixels++;
        stats.HueSectors[sector]++;
    }

    private static void AccumulateInteriorHueStats(ComponentStats stats, int r, int g, int b)
    {
        // 不设 min>228 截断且放宽饱和度下限，以便捕获浅蓝天空等低饱和色块；同时仅对水平内部像素调用以免疫 ClearType 彩边
        var sector = ComputeHueSector(r, g, b, maxMinLimit: 255, minDelta: 16, minSat: 0.12);
        if (sector < 0) return;

        stats.InteriorSaturatedPixels++;
        stats.InteriorHueSectors[sector]++;
    }

    private static double EstimateTypicalCharHeight(List<ComponentStats> components, int imgHeight)
    {
        var heights = new List<int>();
        foreach (var c in components)
        {
            if (c.Height < 6 || c.Width < 2) continue;
            if (c.TouchesLeft && c.TouchesRight && c.Width > c.Height * 4) continue;
            heights.Add(c.Height);
        }

        if (heights.Count == 0) return Math.Min(imgHeight, 24);
        heights.Sort();
        // 偏向较高分位（P60）避开矮标点把行高拉低
        return Math.Max(10.0, heights[(int)Math.Min(heights.Count - 1, heights.Count * 0.60)]);
    }

    private static bool IsEdgeClippedFragment(ComponentStats c, double typicalH, int totalFgArea)
    {
        var lr = (c.TouchesLeft || c.TouchesRight) && !(c.TouchesLeft && c.TouchesRight);
        if (lr && c.Area < totalFgArea * 0.25)
        {
            if (c.Width <= 4 && c.Area < totalFgArea * 0.15)
                return true;
            if (c.Width <= Math.Max(10.0, typicalH * 0.56))
                return true;
            if (c.Height <= typicalH * 0.48 && c.Width <= Math.Max(12.0, typicalH * 0.78))
                return true;
        }

        var tb = (c.TouchesTop || c.TouchesBottom) && !(c.TouchesTop && c.TouchesBottom);
        if (tb && c.Area < totalFgArea * 0.20 && c.Height <= Math.Max(8.0, typicalH * 0.48))
            return true;

        return false;
    }

    private static int ComputeHueSpread(int[] hueSectors, int totalSatPixels, int minActivePixels)
    {
        if (totalSatPixels < 12) return 0;

        var threshold = Math.Max(minActivePixels, (int)Math.Floor(totalSatPixels * 0.16));
        var active = new List<int>(12);
        for (var s = 0; s < 12; s++)
        {
            if (hueSectors[s] >= threshold)
                active.Add(s);
        }

        var maxDist = 0;
        for (var i = 0; i < active.Count; i++)
        {
            for (var j = i + 1; j < active.Count; j++)
            {
                var d = Math.Abs(active[i] - active[j]) * 30;
                if (d > 180) d = 360 - d;
                if (d > maxDist) maxDist = d;
            }
        }
        return maxDist;
    }

    private static void AnalyzeHueProfile(ComponentStats c)
    {
        if (c.SaturatedPixels >= 12)
        {
            var bestSector = -1;
            var bestCount = 0;
            for (var s = 0; s < 12; s++)
            {
                if (c.HueSectors[s] > bestCount)
                {
                    bestCount = c.HueSectors[s];
                    bestSector = s;
                }
            }
            c.DominantHueSector = bestSector;
        }

        // 只依据非边缘内部像素判断多色色相跨度，避免窄字母的 ClearType 左右亚像素彩边触发误杀
        c.MaxHueSpread = ComputeHueSpread(c.InteriorHueSectors, c.InteriorSaturatedPixels, minActivePixels: 6);
    }

    private static bool HasDistinctTextHues(List<ComponentStats> textComponents)
    {
        var textHues = new List<int>();
        foreach (var c in textComponents)
        {
            if (c.DominantHueSector < 0 || c.SaturatedRatio < 0.25 || c.SaturatedPixels < 8) continue;
            textHues.Add(c.DominantHueSector);
        }

        if (textHues.Count < 2) return false;
        for (var i = 0; i < textHues.Count; i++)
        {
            for (var j = i + 1; j < textHues.Count; j++)
            {
                var d = Math.Abs(textHues[i] - textHues[j]) * 30;
                if (d > 180) d = 360 - d;
                if (d >= 55) return true;
            }
        }
        return false;
    }

    private static bool IsMultiColorIconCandidate(ComponentStats c, double typicalH)
    {
        var cw = c.Width;
        var ch = c.Height;
        if (cw < 8 || ch < 8) return false;
        if (Math.Max(cw, ch) > Math.Max(72.0, typicalH * 2.6)) return false;

        var aspect = cw / (double)ch;
        if (aspect < 0.50 || aspect > 1.95) return false;
        if (c.FillRatio < 0.26) return false;
        var intRatio = c.InteriorSaturatedPixels / (double)Math.Max(1, c.Area);
        if (c.SaturatedRatio < 0.16 && intRatio < 0.12) return false;

        return c.MaxHueSpread >= 55;
    }

    private static List<(List<ComponentStats> Members, ComponentStats MergedBox)> ExtractOverlappingIconClusters(
        List<ComponentStats> normalTextComponents, double typicalH, out HashSet<int> clusteredMemberIds)
    {
        var result = new List<(List<ComponentStats>, ComponentStats)>();
        clusteredMemberIds = new HashSet<int>();
        if (normalTextComponents.Count < 2) return result;

        var maxPart = Math.Max(56.0, typicalH * 2.2);
        var maxMerged = Math.Max(64.0, typicalH * 2.4);
        var small = new List<ComponentStats>();
        foreach (var c in normalTextComponents)
        {
            if (Math.Max(c.Width, c.Height) <= maxPart)
                small.Add(c);
        }
        if (small.Count < 2) return result;

        var visited = new bool[small.Count];
        var bfs = new Queue<int>();
        var mergedSectors = new int[12];

        for (var i = 0; i < small.Count; i++)
        {
            if (visited[i]) continue;
            visited[i] = true;
            bfs.Enqueue(i);
            var members = new List<ComponentStats>();

            while (bfs.Count > 0)
            {
                var curIdx = bfs.Dequeue();
                var cur = small[curIdx];
                members.Add(cur);

                for (var j = 0; j < small.Count; j++)
                {
                    if (visited[j]) continue;
                    var other = small[j];
                    if (cur.MinX <= other.MaxX + 1 && other.MinX <= cur.MaxX + 1
                        && cur.MinY <= other.MaxY + 1 && other.MinY <= cur.MaxY + 1)
                    {
                        visited[j] = true;
                        bfs.Enqueue(j);
                    }
                }
            }

            if (members.Count < 2) continue;

            var minX = int.MaxValue;
            var maxX = int.MinValue;
            var minY = int.MaxValue;
            var maxY = int.MinValue;
            var sumArea = 0;
            var sumIntSat = 0;
            Array.Clear(mergedSectors, 0, 12);

            foreach (var m in members)
            {
                if (m.MinX < minX) minX = m.MinX;
                if (m.MaxX > maxX) maxX = m.MaxX;
                if (m.MinY < minY) minY = m.MinY;
                if (m.MaxY > maxY) maxY = m.MaxY;
                sumArea += m.Area;
                sumIntSat += m.InteriorSaturatedPixels;
                for (var s = 0; s < 12; s++)
                    mergedSectors[s] += m.InteriorHueSectors[s];
            }

            var cw = maxX - minX + 1;
            var ch = maxY - minY + 1;
            var aspect = cw / (double)Math.Max(1, ch);
            if (cw > maxMerged || ch > maxMerged || aspect < 0.55 || aspect > 1.85) continue;
            if (sumIntSat < 16) continue;
            if (sumIntSat / (double)Math.Max(1, sumArea) < 0.12) continue;
            if (sumArea / (double)Math.Max(1, cw * ch) < 0.20) continue;

            var spread = ComputeHueSpread(mergedSectors, sumIntSat, minActivePixels: 6);
            if (spread < 55) continue;

            var mergedBox = new ComponentStats
            {
                Id = -1,
                MinX = minX,
                MaxX = maxX,
                MinY = minY,
                MaxY = maxY,
                Area = sumArea,
                InteriorSaturatedPixels = sumIntSat,
                MaxHueSpread = spread,
            };
            result.Add((members, mergedBox));
            foreach (var m in members)
                clusteredMemberIds.Add(m.Id);
        }

        return result;
    }

    private static void EraseMaskedComponents(
        byte[] buffer,
        int[] labels,
        List<ComponentStats> components,
        HashSet<int> trimmedIds,
        HashSet<int> maskIconIds,
        List<ComponentStats> confirmedIcons,
        Color bg,
        int w,
        int h,
        int stride)
    {
        var compById = new Dictionary<int, ComponentStats>(components.Count);
        foreach (var c in components) compById[c.Id] = c;

        // 先擦除明确命中的连通域像素，并温和清理紧邻边缘的 1px 抗锯齿半透明彩边
        var eraseFlags = new bool[w * h];
        for (var y = 0; y < h; y++)
        {
            for (var x = 0; x < w; x++)
            {
                var idx = y * w + x;
                var lb = labels[idx];
                if (lb == 0) continue;
                if (trimmedIds.Contains(lb) || maskIconIds.Contains(lb))
                    eraseFlags[idx] = true;
            }
        }

        // 把已确认图标包围盒内部及紧贴包裹它的外框（如破图图标的灰色方框）一并擦除，不波及外部文字
        foreach (var ic in confirmedIcons)
        {
            var padBox = Math.Max(5, (int)Math.Round(Math.Max(ic.Width, ic.Height) * 0.35));
            var x0 = Math.Max(0, ic.MinX - 2);
            var x1 = Math.Min(w - 1, ic.MaxX + 2);
            var y0 = Math.Max(0, ic.MinY - 2);
            var y1 = Math.Min(h - 1, ic.MaxY + 2);
            for (var y = y0; y <= y1; y++)
            {
                for (var x = x0; x <= x1; x++)
                {
                    var idx = y * w + x;
                    var lb = labels[idx];
                    if (lb == 0)
                    {
                        eraseFlags[idx] = true;
                        continue;
                    }
                    if (maskIconIds.Contains(lb) || trimmedIds.Contains(lb))
                    {
                        eraseFlags[idx] = true;
                        continue;
                    }
                    if (compById.TryGetValue(lb, out var inner)
                        && inner.MinX >= ic.MinX - padBox && inner.MaxX <= ic.MaxX + padBox
                        && inner.MinY >= ic.MinY - padBox && inner.MaxY <= ic.MaxY + padBox
                        && inner.SaturatedRatio < 0.25)
                    {
                        eraseFlags[idx] = true;
                    }
                }
            }
        }

        // 对被擦除像素的 4 邻域残留半色缘做温和净化（不动任何保留连通域内的像素）
        var fringeFlags = new bool[w * h];
        for (var y = 0; y < h; y++)
        {
            for (var x = 0; x < w; x++)
            {
                var idx = y * w + x;
                if (!eraseFlags[idx]) continue;
                for (var dir = 0; dir < 4; dir++)
                {
                    var nx = dir == 0 ? x - 1 : dir == 1 ? x + 1 : x;
                    var ny = dir == 2 ? y - 1 : dir == 3 ? y + 1 : y;
                    if (nx < 0 || nx >= w || ny < 0 || ny >= h) continue;
                    var nIdx = ny * w + nx;
                    if (!eraseFlags[nIdx] && labels[nIdx] == 0)
                        fringeFlags[nIdx] = true;
                }
            }
        }

        for (var y = 0; y < h; y++)
        {
            var rowOff = y * stride;
            var idxOff = y * w;
            for (var x = 0; x < w; x++)
            {
                var idx = idxOff + x;
                if (!eraseFlags[idx] && !fringeFlags[idx]) continue;
                var p = rowOff + x * 4;
                buffer[p] = bg.B;
                buffer[p + 1] = bg.G;
                buffer[p + 2] = bg.R;
                buffer[p + 3] = 0xFF;
            }
        }
    }

    private static Bitmap PadBitmap(Bitmap src, Color bg, int pad)
    {
        if (pad <= 0)
        {
            var copy = new Bitmap(src.Width, src.Height, PixelFormat.Format32bppArgb);
            using var gc = Graphics.FromImage(copy);
            gc.DrawImageUnscaled(src, 0, 0);
            return copy;
        }

        var pw = src.Width + pad * 2;
        var ph = src.Height + pad * 2;
        var padded = new Bitmap(pw, ph, PixelFormat.Format32bppArgb);
        using var g = Graphics.FromImage(padded);
        g.Clear(Color.FromArgb(0xFF, bg.R, bg.G, bg.B));
        g.DrawImageUnscaled(src, pad, pad);
        return padded;
    }

    /// <summary>按字高归一化缩放后再补宽留白，兼顾特大单字（缩小到 ~52px）和超小单字（放大到 ~48px）。</summary>
    private static Bitmap NormalizeGlyphHeightBitmap(
        Bitmap src, Color bg, double targetHeightPx, double currentGlyphH, int padPx)
    {
        var scale = targetHeightPx / Math.Max(6.0, currentGlyphH);
        scale = Math.Clamp(scale, 0.08, 4.0);

        var scaledW = Math.Max(4, (int)Math.Round(src.Width * scale));
        var scaledH = Math.Max(4, (int)Math.Round(src.Height * scale));
        var outW = scaledW + padPx * 2;
        var outH = scaledH + padPx * 2;

        var result = new Bitmap(outW, outH, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(result))
        {
            g.Clear(Color.FromArgb(0xFF, bg.R, bg.G, bg.B));
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.HighQuality;
            g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;
            g.DrawImage(src, padPx, padPx, scaledW, scaledH);
        }
        return result;
    }

    private static bool ContainsCjk(string s)
    {
        foreach (var ch in s)
        {
            if ((ch >= '\u4E00' && ch <= '\u9FFF')
                || (ch >= '\u3400' && ch <= '\u4DBF')
                || (ch >= '\u3040' && ch <= '\u30FF')
                || (ch >= '\uAC00' && ch <= '\uD7AF'))
                return true;
        }
        return false;
    }

    /// <summary>
    /// 当主引擎（中文包）只识别出纯拉丁/英文文本时，用 en-US 引擎交叉复核：
    /// 修复中文 OCR 对带下划线英文窄字母（如 RackNerd 中的 r → 空格）的丢字问题。
    /// </summary>
    private static async Task<string> CrossCheckEnglishAsync(OcrEngine primary, SoftwareBitmap sb, string primaryText)
    {
        if (ContainsCjk(primaryText)) return primaryText;

        var enEngine = ResolveEnglishEngine();
        if (enEngine == null || ReferenceEquals(enEngine, primary)) return primaryText;

        var enText = CleanOcrLines(await RunEngineAsync(enEngine, sb));
        if (string.IsNullOrWhiteSpace(enText) || ContainsCjk(enText)) return primaryText;

        return ScoreEnglishOcr(enText) > ScoreEnglishOcr(primaryText) ? enText : primaryText;
    }

    private static int ScoreEnglishOcr(string s)
    {
        var tokens = s.Split(new[] { ' ', '\t', '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries);
        var score = 0;
        foreach (var t in tokens)
        {
            if (t.Length == 1 && char.IsLetter(t[0]) && t != "I" && t != "a" && t != "A")
                score -= 12;
            else if (t.Length >= 3)
                score += t.Length * 2;
            else
                score += t.Length;

            foreach (var ch in t)
            {
                if (ch <= 0x7F && (char.IsLetterOrDigit(ch) || ch == '?' || ch == '.' || ch == ',' || ch == '_' || ch == '-'))
                    score += 2;
                else if (ch > 0x7F)
                    score -= 6;
            }
        }
        return score;
    }

    /// <summary>
    /// 单个孤立字符（极小选区或 200px+ 特大单字）在 Windows OCR 下常整行被拒识：
    /// 提取前景紧致框，归一化字高并水平重复排列 3 份，让引擎将其视为正常字行再提取一致结果。
    /// </summary>
    private static async Task<string> RecognizeRepeatedSingleGlyphAsync(
        Bitmap cleanedBmp, Color bg, OcrPreprocessStats stats, OcrEngine primary)
    {
        if (stats.ForegroundWidth <= 0 || stats.ForegroundHeight <= 0) return "";
        if (stats.ForegroundWidth > stats.ForegroundHeight * 2.4 && stats.NormalComponents > 3) return "";

        var padCrop = 2;
        var cx = Math.Max(0, stats.ForegroundX - padCrop);
        var cy = Math.Max(0, stats.ForegroundY - padCrop);
        var cw = Math.Min(cleanedBmp.Width - cx, stats.ForegroundWidth + padCrop * 2);
        var ch = Math.Min(cleanedBmp.Height - cy, stats.ForegroundHeight + padCrop * 2);
        if (cw < 3 || ch < 3) return "";

        var enEngine = ResolveEnglishEngine();
        var srcRect = new Rectangle(cx, cy, cw, ch);

        var res = await RecognizeRepeatedPassAsync(cleanedBmp, bg, srcRect, stats.ForegroundHeight, padCrop, targetH: 64.0, inkGapRatio: 0.42, primary, enEngine);
        if (!string.IsNullOrEmpty(res)) return res;

        return await RecognizeRepeatedPassAsync(cleanedBmp, bg, srcRect, stats.ForegroundHeight, padCrop, targetH: 44.0, inkGapRatio: 0.45, primary, enEngine);
    }

    private static async Task<string> RecognizeRepeatedPassAsync(
        Bitmap cleanedBmp, Color bg, Rectangle srcRect, int fgHeight, int padCrop, double targetH, double inkGapRatio,
        OcrEngine primary, OcrEngine? enEngine)
    {
        var scale = Math.Clamp(targetH / Math.Max(6.0, fgHeight), 0.08, 6.0);
        var gw = Math.Max(6, (int)Math.Round(srcRect.Width * scale));
        var gh = Math.Max(6, (int)Math.Round(srcRect.Height * scale));
        var gap = Math.Clamp((int)Math.Round(fgHeight * scale * inkGapRatio - padCrop * 2.0 * scale), 2, 36);
        const int outerPad = 36;
        var outW = outerPad * 2 + gw * 3 + gap * 2;
        var outH = outerPad * 2 + gh;

        using var rep = new Bitmap(outW, outH, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(rep))
        {
            g.Clear(Color.FromArgb(0xFF, bg.R, bg.G, bg.B));
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.HighQuality;
            g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;

            for (var i = 0; i < 3; i++)
            {
                var dx = outerPad + i * (gw + gap);
                g.DrawImage(cleanedBmp, new Rectangle(dx, outerPad, gw, gh), srcRect, GraphicsUnit.Pixel);
            }
        }

        using var sb = ToSoftwareBitmap(rep);
        var res = ExtractConsistentRepeatedToken(await RunEngineAsync(primary, sb));
        if (!string.IsNullOrEmpty(res)) return res;

        if (enEngine != null && !ReferenceEquals(enEngine, primary))
        {
            res = ExtractConsistentRepeatedToken(await RunEngineAsync(enEngine, sb));
            if (!string.IsNullOrEmpty(res)) return res;
        }

        return "";
    }

    private static string ExtractConsistentRepeatedToken(string raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return "";

        // 处理 OCR 把 3 个紧密副本合并成 "AAA" / "g gg" / "你你你" 的情形
        var compactSb = new System.Text.StringBuilder(raw.Length);
        foreach (var ch in raw)
        {
            if (!char.IsWhiteSpace(ch) && ch != '/')
                compactSb.Append(ch);
        }
        var compact = compactSb.ToString();
        if (compact.Length >= 3 && compact.Length % 3 == 0)
        {
            var u = compact.Length / 3;
            var unit = compact[..u];
            if (compact.Substring(u, u) == unit && compact.Substring(u * 2, u) == unit)
                return unit;
        }

        var tokens = raw.Split(new[] { ' ', '\t', '\r', '\n', '/' }, StringSplitOptions.RemoveEmptyEntries);
        if (tokens.Length == 0) return "";

        var counts = new Dictionary<string, int>(StringComparer.Ordinal);
        string? best = null;
        var bestCount = 0;
        foreach (var tk in tokens)
        {
            var next = counts.TryGetValue(tk, out var c) ? c + 1 : 1;
            counts[tk] = next;
            if (next > bestCount)
            {
                bestCount = next;
                best = tk;
            }
        }
        if (bestCount >= 2 && best != null) return best;

        if (compact.Length == 2 && compact[0] == compact[1])
            return compact[0].ToString();

        return "";
    }

    /// <summary>小选区才放大的像素上限（约 250 万像素，相当于 1600×1560）。</summary>
    private const long UpscalePixelLimit = 2_500_000;

    /// <summary>
    /// 直接缩放到 SoftwareBitmap：不再经过“放大位图 → PNG 编码 → 内存流 → 解码”的链路，
    /// 同一张图不会在内存里同时存在好几份。小字选区放大 2 倍识别率更高；
    /// 大选区放大收益很小却会把内存涨 4 倍，保持原尺寸。
    /// </summary>
    private static SoftwareBitmap ScaleToSoftwareBitmap(Bitmap src, int maxDimension)
    {
        var width = src.Width;
        var height = src.Height;
        var scale = (long)width * height <= UpscalePixelLimit ? 2 : 1;
        if (maxDimension > 0)
        {
            while (scale > 1 && Math.Max(width, height) * scale > maxDimension) scale--;
        }

        if (scale == 1)
            return ToSoftwareBitmap(src);

        using var big = new Bitmap(width * scale, height * scale, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(big))
        {
            g.InterpolationMode = System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
            g.SmoothingMode = System.Drawing.Drawing2D.SmoothingMode.HighQuality;
            g.PixelOffsetMode = System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;
            g.DrawImage(src, 0, 0, big.Width, big.Height);
        }

        return ToSoftwareBitmap(big);
    }

    private static SoftwareBitmap ToSoftwareBitmap(Bitmap bmp)
    {
        var rect = new Rectangle(0, 0, bmp.Width, bmp.Height);
        var data = bmp.LockBits(rect, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        try
        {
            var rowBytes = bmp.Width * 4;
            var buffer = new byte[rowBytes * bmp.Height];

            // Stride 对 32bpp 恒等于 width*4，这里仍按行拷贝以防万一
            for (var row = 0; row < bmp.Height; row++)
            {
                Marshal.Copy(
                    IntPtr.Add(data.Scan0, row * data.Stride), buffer, row * rowBytes, rowBytes);
            }

            // 屏幕抓图的 alpha 通道没有意义，统一置为不透明，避免被当成透明像素
            for (var i = 3; i < buffer.Length; i += 4) buffer[i] = 0xFF;

            return SoftwareBitmap.CreateCopyFromBuffer(
                System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions.AsBuffer(buffer),
                BitmapPixelFormat.Bgra8, bmp.Width, bmp.Height, BitmapAlphaMode.Premultiplied);
        }
        finally
        {
            bmp.UnlockBits(data);
        }
    }
}
