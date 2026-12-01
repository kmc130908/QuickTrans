using System.IO;
using System.IO.Compression;
using System.Net.Http;
using System.Security.Cryptography;
using QuickTrans.Models;

namespace QuickTrans.Services;

/// <summary>下载进度。Phase 用于界面显示当前阶段。</summary>
public sealed record DownloadProgress(long Received, long Total, string Phase)
{
    public double Percent => Total > 0 ? Math.Clamp(Received * 100.0 / Total, 0, 100) : 0;
}

/// <summary>
/// 可下载组件（GPU 引擎、模型）的安装与卸载。
/// 下载走断点续传，完成后做 SHA256 校验，再解压到目标目录。
/// </summary>
public sealed class ComponentManager
{
    private readonly string _baseDir;
    private readonly HttpClient _http;

    public ComponentManager(string baseDir)
    {
        _baseDir = baseDir;
        _http = new HttpClient { Timeout = Timeout.InfiniteTimeSpan };
        // 魔搭 ModelScope 等部分 CDN 对无 User-Agent 请求会返回 403
        _http.DefaultRequestHeaders.TryAddWithoutValidation(
            "User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
    }

    public string TextModelsDir => Path.Combine(_baseDir, "text-models");
    public string VisionModelsDir => Path.Combine(_baseDir, "vision-models");
    public string ModelsDir => TextModelsDir;
    public string EngineDir => Path.Combine(_baseDir, "engine");
    public string EngineCpuDir => Path.Combine(_baseDir, "engine-cpu");
    public string OcrEngineDir => Path.Combine(_baseDir, "ocr-engine");
    public string OcrModelsDir => Path.Combine(_baseDir, "ocr-models");

    /// <summary>
    /// 查找组件对应的已安装文件路径。
    /// </summary>
    public string? FindInstalledFile(ComponentItem item, IEnumerable<string>? extraPaths = null)
    {
        if (string.IsNullOrWhiteSpace(item.CheckFile)) return null;
        var target = Path.Combine(_baseDir, item.Target);
        var exact = Path.Combine(target, item.CheckFile);

        if (string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
        {
            if (IsOcrModelDirReady(target, item.CheckFile))
                return exact;

            if (extraPaths != null)
            {
                foreach (var dir in extraPaths)
                {
                    try
                    {
                        if (!string.IsNullOrWhiteSpace(dir) && IsOcrModelDirReady(dir, item.CheckFile))
                            return Path.Combine(dir, item.CheckFile);
                    }
                    catch { }
                }
            }
            return null;
        }

        if (string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase))
        {
            if (IsVisionModelDirReady(target, item.CheckFile))
                return exact;

            // 检查用户是否已把主模型 + 匹配 mmproj 直接放进了 vision-models\ 根目录
            try
            {
                if (Directory.Exists(VisionModelsDir))
                {
                    var rootGgufs = Directory.GetFiles(VisionModelsDir, "*.gguf", SearchOption.TopDirectoryOnly)
                        .Select(Path.GetFullPath).ToList();
                    var rootMm = rootGgufs.Where(EngineManager.IsMmprojFile).ToList();
                    foreach (var f in rootGgufs.Where(p => !EngineManager.IsMmprojFile(p)))
                    {
                        if (MatchesVision(Path.GetFileName(f))
                            && EngineManager.FindBestMatchingMmproj(f, rootMm) != null)
                            return f;
                    }
                }
            }
            catch { }

            if (extraPaths != null)
            {
                foreach (var p in extraPaths)
                {
                    try
                    {
                        if (!string.IsNullOrWhiteSpace(p) && File.Exists(p) && MatchesVision(Path.GetFileName(p)))
                            return p;
                    }
                    catch { }
                }
            }
            return null;
        }

        bool MatchesVision(string fileName)
        {
            if (string.Equals(fileName, item.CheckFile, StringComparison.OrdinalIgnoreCase))
                return true;
            if (item.MatchPrefixes is { Length: > 0 })
            {
                foreach (var pre in item.MatchPrefixes)
                    if (!string.IsNullOrWhiteSpace(pre) && fileName.Contains(pre, StringComparison.OrdinalIgnoreCase))
                        return true;
            }
            return false;
        }

        if (File.Exists(exact)) return exact;

        if (!string.Equals(item.Kind, "model", StringComparison.OrdinalIgnoreCase))
            return null;

        bool Matches(string fileName)
        {
            if (string.Equals(fileName, item.CheckFile, StringComparison.OrdinalIgnoreCase))
                return true;
            if (item.MatchPrefixes is { Length: > 0 })
            {
                foreach (var p in item.MatchPrefixes)
                {
                    if (!string.IsNullOrWhiteSpace(p)
                        && fileName.Contains(p, StringComparison.OrdinalIgnoreCase))
                        return true;
                }
            }
            return false;
        }

        try
        {
            if (Directory.Exists(target))
            {
                foreach (var f in Directory.GetFiles(target, "*.gguf", SearchOption.TopDirectoryOnly))
                {
                    if (Matches(Path.GetFileName(f)))
                        return f;
                }
            }
        }
        catch { }

        if (extraPaths != null)
        {
            foreach (var p in extraPaths)
            {
                try
                {
                    if (!string.IsNullOrWhiteSpace(p) && File.Exists(p) && Matches(Path.GetFileName(p)))
                        return p;
                }
                catch { }
            }
        }

        return null;
    }

    private static bool IsVisionModelDirReady(string dir, string checkFile)
    {
        if (!Directory.Exists(dir)) return false;
        var exact = Path.Combine(dir, checkFile);
        if (!File.Exists(exact)) return false;
        return Directory.GetFiles(dir, "*.gguf", SearchOption.TopDirectoryOnly)
            .Any(EngineManager.IsMmprojFile);
    }

    private static bool IsOcrModelDirReady(string dir, string checkFile)
    {
        if (!Directory.Exists(dir)) return false;
        var exact = Path.Combine(dir, checkFile);
        if (!File.Exists(exact)) return false;
        var onnx = Directory.GetFiles(dir, "*.onnx", SearchOption.TopDirectoryOnly);
        var hasDet = onnx.Any(f => Path.GetFileName(f).Contains("det", StringComparison.OrdinalIgnoreCase));
        var hasRec = onnx.Any(f => Path.GetFileName(f).Contains("rec", StringComparison.OrdinalIgnoreCase));
        return hasDet && hasRec;
    }

    /// <summary>组件是否已经装好（支持自动识别同系列模型与外部路径）。</summary>
    public bool IsInstalled(ComponentItem item, IEnumerable<string>? extraPaths = null) =>
        FindInstalledFile(item, extraPaths) != null;

    /// <summary>判断给定路径是否位于安装目录内部托管目录（text-models / vision-models / ocr-engine / ocr-models）。</summary>
    public bool IsInsideManagedDir(string filePath)
    {
        try
        {
            var full = Path.GetFullPath(filePath);
            foreach (var root in new[] { TextModelsDir, VisionModelsDir, OcrEngineDir, OcrModelsDir })
            {
                var dir = Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
                if (full.StartsWith(dir, StringComparison.OrdinalIgnoreCase))
                    return true;
            }
            return false;
        }
        catch { return false; }
    }

    public bool IsInsideModelsDir(string filePath) => IsInsideManagedDir(filePath);

    /// <summary>判断是否由本组件项的托管目录安装（手动放入 models 根目录或外部路径只显示「已有」，不可通过此按钮删除）。</summary>
    public bool IsManagedInstall(ComponentItem item, string matchedPath)
    {
        try
        {
            if (string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase)
                || string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
            {
                var full = Path.GetFullPath(matchedPath);
                var targetDir = Path.GetFullPath(Path.Combine(_baseDir, item.Target)).TrimEnd(Path.DirectorySeparatorChar)
                                + Path.DirectorySeparatorChar;
                return full.StartsWith(targetDir, StringComparison.OrdinalIgnoreCase);
            }
            return IsInsideManagedDir(matchedPath);
        }
        catch
        {
            return false;
        }
    }

    private static List<string> BuildUrlOrder(string globalUrl, string cnMirrorUrl, string downloadSource)
    {
        var list = new List<string>(2);
        var preferGlobal = string.Equals(downloadSource, "global", StringComparison.OrdinalIgnoreCase);
        var first = preferGlobal ? globalUrl : cnMirrorUrl;
        var second = preferGlobal ? cnMirrorUrl : globalUrl;

        if (!string.IsNullOrWhiteSpace(first)) list.Add(first);
        if (!string.IsNullOrWhiteSpace(second) && !string.Equals(first, second, StringComparison.Ordinal))
            list.Add(second);
        return list;
    }

    public Task DownloadAsync(
        ComponentItem item,
        IProgress<DownloadProgress>? progress,
        CancellationToken ct = default)
        => DownloadAsync(item, progress, "cn", ct);

    /// <summary>下载并安装组件。按用户选择的下载渠道排序地址，首地址失败自动回落备选地址。</summary>
    public async Task DownloadAsync(
        ComponentItem item,
        IProgress<DownloadProgress>? progress,
        string downloadSource,
        CancellationToken ct = default)
    {
        var targetDir = Path.Combine(_baseDir, item.Target);
        Directory.CreateDirectory(targetDir);

        if (string.Equals(item.ArchiveKind, "multi", StringComparison.OrdinalIgnoreCase)
            && item.Files is { Count: > 0 })
        {
            await DownloadMultiFilesAsync(item, targetDir, progress, downloadSource, ct);
            return;
        }

        var temp = Path.Combine(_baseDir, $".download-{item.Id}.part");
        var isArchive = string.Equals(item.ArchiveKind, "zip", StringComparison.OrdinalIgnoreCase);

        var existing = File.Exists(temp) ? new FileInfo(temp).Length : 0;
        if (existing > 0 && progress != null)
            progress.Report(new DownloadProgress(existing, item.SizeBytes, "继续上次的下载"));

        var urls = BuildUrlOrder(item.Url, item.MirrorUrl, downloadSource);
        await DownloadWithFallbackAsync(urls, temp, item.SizeBytes, progress, ct);

        try { if (File.Exists(temp + ".chunks")) File.Delete(temp + ".chunks"); } catch { }

        if (!string.IsNullOrWhiteSpace(item.Sha256))
        {
            progress?.Report(new DownloadProgress(1, 1, "校验文件完整性 (SHA256)"));
            var actual = await ComputeSha256Async(temp, ct);
            if (!actual.Equals(item.Sha256, StringComparison.OrdinalIgnoreCase))
            {
                try { File.Delete(temp); } catch { }
                throw new InvalidOperationException(
                    "下载的文件 SHA256 校验失败，可能不完整或被篡改，已自动清理。请重试。");
            }
        }
        else if (string.Equals(item.Kind, "model", StringComparison.OrdinalIgnoreCase))
        {
            progress?.Report(new DownloadProgress(1, 1, "校验模型文件头"));
            var gguf = EngineManager.ValidateGgufHeader(temp);
            if (!gguf.Ok)
            {
                try { File.Delete(temp); } catch { }
                throw new InvalidOperationException(gguf.Reason + "（已自动清理损坏文件，请重试）");
            }
        }

        if (item.Id is "engine-vulkan" or "engine-cuda")
            BackupCpuEngineIfNeeded(progress);

        progress?.Report(new DownloadProgress(1, 1, "正在安装"));
        if (isArchive)
        {
            ExtractZipSafely(temp, targetDir);
            try { File.Delete(temp); } catch { }
        }
        else
        {
            var dest = Path.Combine(targetDir, item.CheckFile);
            if (File.Exists(dest)) File.Delete(dest);
            File.Move(temp, dest, overwrite: true);
        }

        progress?.Report(new DownloadProgress(1, 1, "完成"));
    }

    private async Task DownloadMultiFilesAsync(
        ComponentItem item, string targetDir, IProgress<DownloadProgress>? progress,
        string downloadSource, CancellationToken ct)
    {
        var files = item.Files!;
        var totalAll = item.SizeBytes > 0 ? item.SizeBytes : files.Sum(f => f.SizeBytes);
        long completedBefore = 0;

        for (var i = 0; i < files.Count; i++)
        {
            var f = files[i];
            var dest = Path.Combine(targetDir, f.FileName);
            if (File.Exists(dest) && new FileInfo(dest).Length >= Math.Max(1024, f.SizeBytes - 1024))
            {
                completedBefore += f.SizeBytes > 0 ? f.SizeBytes : new FileInfo(dest).Length;
                progress?.Report(new DownloadProgress(completedBefore, totalAll, $"已就绪 {f.FileName} ({i + 1}/{files.Count})"));
                continue;
            }

            var temp = Path.Combine(_baseDir, $".download-{item.Id}-{i}.part");
            var urls = BuildUrlOrder(f.Url, f.MirrorUrl, downloadSource);
            var baseOffset = completedBefore;
            var fileProgress = new Progress<DownloadProgress>(p =>
            {
                var curTotal = baseOffset + p.Received;
                progress?.Report(new DownloadProgress(
                    Math.Min(curTotal, totalAll),
                    totalAll,
                    $"下载 {f.FileName} ({i + 1}/{files.Count})"));
            });

            await DownloadWithFallbackAsync(urls, temp, f.SizeBytes, fileProgress, ct);
            try { if (File.Exists(temp + ".chunks")) File.Delete(temp + ".chunks"); } catch { }

            if (LooksLikeHtmlError(temp))
            {
                try { File.Delete(temp); } catch { }
                throw new InvalidOperationException($"下载 {f.FileName} 返回了网页而非模型文件，请切换下载源重试");
            }

            if (f.FileName.EndsWith(".gguf", StringComparison.OrdinalIgnoreCase))
            {
                var gguf = EngineManager.ValidateGgufHeader(temp);
                if (!gguf.Ok)
                {
                    try { File.Delete(temp); } catch { }
                    throw new InvalidOperationException($"{f.FileName}: {gguf.Reason}");
                }
            }

            if (File.Exists(dest)) File.Delete(dest);
            File.Move(temp, dest, overwrite: true);
            completedBefore += f.SizeBytes > 0 ? f.SizeBytes : new FileInfo(dest).Length;
        }

        progress?.Report(new DownloadProgress(totalAll, totalAll, "完成"));
    }

    private async Task DownloadWithFallbackAsync(
        List<string> urls, string temp, long expectedSize,
        IProgress<DownloadProgress>? progress, CancellationToken ct)
    {
        Exception? lastError = null;
        foreach (var url in urls)
        {
            try
            {
                await DownloadBestAsync(url, temp, expectedSize, progress, ct);
                lastError = null;
                break;
            }
            catch (OperationCanceledException)
            {
                throw;
            }
            catch (Exception ex)
            {
                lastError = ex;
            }
        }

        if (lastError != null)
            throw new InvalidOperationException("下载失败：" + lastError.Message, lastError);
    }

    private static bool LooksLikeHtmlError(string filePath)
    {
        try
        {
            using var fs = File.OpenRead(filePath);
            var buf = new byte[Math.Min(256, (int)Math.Min(fs.Length, 256))];
            var read = fs.Read(buf, 0, buf.Length);
            if (read < 16) return true;
            var head = System.Text.Encoding.ASCII.GetString(buf, 0, read).TrimStart();
            return head.StartsWith("<!DOCTYPE", StringComparison.OrdinalIgnoreCase)
                || head.StartsWith("<html", StringComparison.OrdinalIgnoreCase);
        }
        catch { return false; }
    }

    private const int ParallelChunks = 4;
    private const long ParallelThresholdBytes = 8L * 1024 * 1024;

    /// <summary>
    /// 优先探测服务器是否支持 HTTP Range 并发下载：支持且文件 ≥ 8MB 时使用 4 线程分片下载（提速 2–4 倍，支持断点续传）；
    /// 不支持时平滑回落单线程断点续传。
    /// </summary>
    private async Task DownloadBestAsync(
        string url, string tempPath, long expectedSize,
        IProgress<DownloadProgress>? progress, CancellationToken ct)
    {
        var metaPath = tempPath + ".chunks";

        // 如果上次遗留了单线程 .part（没有 .chunks 元数据），继续单线程续传避免浪费已下流量
        var hasLegacySinglePart = File.Exists(tempPath) && !File.Exists(metaPath) && new FileInfo(tempPath).Length > 0;
        if (!hasLegacySinglePart)
        {
            var (supportsRange, remoteTotal) = await ProbeRangeSupportAsync(url, ct);
            if (supportsRange && remoteTotal >= ParallelThresholdBytes)
            {
                await DownloadParallelAsync(url, tempPath, metaPath, remoteTotal, progress, ct);
                return;
            }
        }

        await DownloadWithResumeAsync(url, tempPath, expectedSize, progress, ct);
    }

    private async Task<(bool SupportsRange, long TotalBytes)> ProbeRangeSupportAsync(string url, CancellationToken ct)
    {
        try
        {
            using var req = new HttpRequestMessage(HttpMethod.Get, url);
            req.Headers.Range = new System.Net.Http.Headers.RangeHeaderValue(0, 0);
            using var resp = await _http.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, ct);
            if (resp.StatusCode == System.Net.HttpStatusCode.PartialContent
                && resp.Content.Headers.ContentRange?.Length is long total
                && total > 0)
            {
                return (true, total);
            }
            return (false, resp.Content.Headers.ContentLength ?? 0);
        }
        catch
        {
            return (false, 0);
        }
    }

    private async Task DownloadParallelAsync(
        string url, string tempPath, string metaPath, long totalBytes,
        IProgress<DownloadProgress>? progress, CancellationToken ct)
    {
        var chunkCount = ParallelChunks;
        var chunkSize = totalBytes / chunkCount;
        var starts = new long[chunkCount];
        var ends = new long[chunkCount];
        var done = new long[chunkCount];

        for (var i = 0; i < chunkCount; i++)
        {
            starts[i] = i * chunkSize;
            ends[i] = i == chunkCount - 1 ? totalBytes - 1 : (i + 1) * chunkSize - 1;
        }

        // 尝试加载上次多线程断点进度
        var resumed = false;
        if (File.Exists(tempPath) && File.Exists(metaPath) && new FileInfo(tempPath).Length == totalBytes)
        {
            try
            {
                var lines = File.ReadAllLines(metaPath);
                if (lines.Length == chunkCount + 1
                    && long.TryParse(lines[0], out var savedTotal)
                    && savedTotal == totalBytes)
                {
                    var valid = true;
                    for (var i = 0; i < chunkCount; i++)
                    {
                        var maxLen = ends[i] - starts[i] + 1;
                        if (long.TryParse(lines[i + 1], out var d) && d >= 0 && d <= maxLen)
                            done[i] = d;
                        else { valid = false; break; }
                    }
                    resumed = valid;
                }
            }
            catch { resumed = false; }
        }

        if (!resumed)
        {
            Array.Clear(done, 0, chunkCount);
            await using (var initFs = new FileStream(tempPath, FileMode.Create, FileAccess.Write, FileShare.ReadWrite))
            {
                initFs.SetLength(totalBytes);
            }
        }

        long totalReceived = done.Sum();
        var metaGate = new object();
        var lastReportTicks = 0L;
        var lastMetaTicks = 0L;

        void PersistMeta()
        {
            lock (metaGate)
            {
                try
                {
                    var lines = new string[chunkCount + 1];
                    lines[0] = totalBytes.ToString();
                    for (var i = 0; i < chunkCount; i++)
                        lines[i + 1] = Volatile.Read(ref done[i]).ToString();
                    File.WriteAllLines(metaPath, lines);
                }
                catch { }
            }
        }

        void ReportNow(bool force = false)
        {
            var now = Environment.TickCount64;
            if (!force && now - Volatile.Read(ref lastReportTicks) < 120) return;
            Volatile.Write(ref lastReportTicks, now);
            progress?.Report(new DownloadProgress(Interlocked.Read(ref totalReceived), totalBytes, $"多线程下载中 ({chunkCount}x)"));

            if (force || now - Volatile.Read(ref lastMetaTicks) >= 600)
            {
                Volatile.Write(ref lastMetaTicks, now);
                PersistMeta();
            }
        }

        ReportNow(force: true);

        async Task DownloadChunkAsync(int idx)
        {
            var chunkLen = ends[idx] - starts[idx] + 1;
            for (var attempt = 0; attempt < 3; attempt++)
            {
                var curDone = Volatile.Read(ref done[idx]);
                if (curDone >= chunkLen) return;

                try
                {
                    var rangeStart = starts[idx] + curDone;
                    var rangeEnd = ends[idx];
                    using var req = new HttpRequestMessage(HttpMethod.Get, url);
                    req.Headers.Range = new System.Net.Http.Headers.RangeHeaderValue(rangeStart, rangeEnd);
                    using var resp = await _http.SendAsync(req, HttpCompletionOption.ResponseHeadersRead, ct);
                    if (resp.StatusCode != System.Net.HttpStatusCode.PartialContent)
                        throw new IOException($"分片请求未返回 206（状态码 {(int)resp.StatusCode}）");

                    await using var netStream = await resp.Content.ReadAsStreamAsync(ct);
                    await using var fs = new FileStream(tempPath, FileMode.Open, FileAccess.Write, FileShare.ReadWrite,
                        bufferSize: 81920, useAsync: true);
                    fs.Seek(rangeStart, SeekOrigin.Begin);

                    var buf = new byte[81920];
                    while (true)
                    {
                        var remaining = chunkLen - Volatile.Read(ref done[idx]);
                        if (remaining <= 0) break;
                        var toRead = (int)Math.Min(buf.Length, remaining);
                        var n = await netStream.ReadAsync(buf.AsMemory(0, toRead), ct);
                        if (n <= 0) break;

                        await fs.WriteAsync(buf.AsMemory(0, n), ct);
                        Interlocked.Add(ref done[idx], n);
                        Interlocked.Add(ref totalReceived, n);
                        ReportNow();
                    }

                    if (Volatile.Read(ref done[idx]) >= chunkLen)
                        return;

                    throw new IOException($"分片 {idx + 1} 连接提前中断");
                }
                catch (OperationCanceledException)
                {
                    PersistMeta();
                    throw;
                }
                catch
                {
                    PersistMeta();
                    if (attempt >= 2) throw;
                    await Task.Delay(500 * (attempt + 1), ct);
                }
            }
        }

        try
        {
            var tasks = Enumerable.Range(0, chunkCount).Select(DownloadChunkAsync).ToArray();
            await Task.WhenAll(tasks);
        }
        finally
        {
            PersistMeta();
        }

        var finalReceived = Interlocked.Read(ref totalReceived);
        progress?.Report(new DownloadProgress(finalReceived, totalBytes, "下载完成"));
        if (finalReceived < totalBytes)
            throw new IOException($"下载不完整（{finalReceived}/{totalBytes} 字节），请重试续传");
    }

    private async Task DownloadWithResumeAsync(
        string url, string tempPath, long expectedSize,
        IProgress<DownloadProgress>? progress, CancellationToken ct)
    {
        var existing = File.Exists(tempPath) ? new FileInfo(tempPath).Length : 0;

        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        if (existing > 0)
            request.Headers.Range = new System.Net.Http.Headers.RangeHeaderValue(existing, null);

        using var response = await _http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, ct);

        // 服务器不支持续传（返回 200 而不是 206），只能从头下
        if (existing > 0 && response.StatusCode == System.Net.HttpStatusCode.OK)
        {
            existing = 0;
            try { File.Delete(tempPath); } catch { }
        }
        else
        {
            response.EnsureSuccessStatusCode();
        }

        var total = expectedSize > 0
            ? expectedSize
            : (response.Content.Headers.ContentLength ?? 0) + existing;

        await using var source = await response.Content.ReadAsStreamAsync(ct);
        await using var dest = new FileStream(tempPath, FileMode.Append, FileAccess.Write, FileShare.None,
            bufferSize: 81920, useAsync: true);

        var buffer = new byte[81920];
        long received = existing;
        var lastReport = DateTime.UtcNow;

        while (true)
        {
            var read = await source.ReadAsync(buffer, ct);
            if (read <= 0) break;

            await dest.WriteAsync(buffer.AsMemory(0, read), ct);
            received += read;

            // 限制刷新频率，避免界面被高频进度事件拖慢
            if ((DateTime.UtcNow - lastReport).TotalMilliseconds >= 120)
            {
                lastReport = DateTime.UtcNow;
                progress?.Report(new DownloadProgress(received, total, "下载中"));
            }
        }

        progress?.Report(new DownloadProgress(received, total, "下载完成"));

        // 大小对不上说明连接被中断，保留 .part 供下次续传
        if (total > 0 && received < total)
            throw new IOException($"下载不完整（{received}/{total} 字节），请重试续传");
    }

    private static async Task<string> ComputeSha256Async(string path, CancellationToken ct)
    {
        await using var fs = File.OpenRead(path);
        var hash = await SHA256.HashDataAsync(fs, ct);
        return Convert.ToHexString(hash);
    }

    /// <summary>把当前 engine 目录里的 CPU 引擎备份到 engine-cpu，避免被 GPU 引擎覆盖后丢失。</summary>
    private void BackupCpuEngineIfNeeded(IProgress<DownloadProgress>? progress)
    {
        try
        {
            var engineExe = Path.Combine(EngineDir, "llama-server.exe");
            if (!File.Exists(engineExe)) return;              // 还没有引擎，无需备份
            if (Directory.Exists(EngineCpuDir) &&
                File.Exists(Path.Combine(EngineCpuDir, "llama-server.exe")))
                return;                                        // 已经备份过

            progress?.Report(new DownloadProgress(1, 1, "备份现有 CPU 引擎"));
            CopyDirectory(EngineDir, EngineCpuDir);
        }
        catch
        {
            // 备份失败不影响主流程：GPU 引擎装好后仍能用，只是切不回 CPU
        }
    }

    private static void CopyDirectory(string source, string dest)
    {
        Directory.CreateDirectory(dest);
        foreach (var dir in Directory.GetDirectories(source, "*", SearchOption.AllDirectories))
            Directory.CreateDirectory(dir.Replace(source, dest));
        foreach (var file in Directory.GetFiles(source, "*", SearchOption.AllDirectories))
            File.Copy(file, file.Replace(source, dest), overwrite: true);
    }

    /// <summary>删除组件文件。模型仅删除内部文件，引擎与 OCR 模型套装删对应目录。</summary>
    public void Remove(ComponentItem item)
    {
        var target = Path.Combine(_baseDir, item.Target);

        if (string.Equals(item.Kind, "engine", StringComparison.OrdinalIgnoreCase)
            || string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase)
            || string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
            || string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
        {
            if (Directory.Exists(target)) Directory.Delete(target, recursive: true);
            return;
        }

        var matched = FindInstalledFile(item);
        if (matched != null && IsInsideManagedDir(matched) && File.Exists(matched))
            File.Delete(matched);
    }

    /// <summary>取消下载时清理 .part/.chunks 临时文件与未完成的散落子文件（暂停时不调用）。</summary>
    public void CleanupPartFiles(ComponentItem item)
    {
        try
        {
            foreach (var f in Directory.GetFiles(_baseDir, $".download-{item.Id}*", SearchOption.TopDirectoryOnly))
            {
                try { File.Delete(f); } catch { }
            }
        }
        catch { }

        if (string.Equals(item.ArchiveKind, "multi", StringComparison.OrdinalIgnoreCase)
            && item.Files is { Count: > 0 }
            && FindInstalledFile(item) == null)
        {
            var targetDir = Path.Combine(_baseDir, item.Target);
            if (Directory.Exists(targetDir))
            {
                foreach (var cf in item.Files)
                {
                    var p = Path.Combine(targetDir, cf.FileName);
                    try { if (File.Exists(p)) File.Delete(p); } catch { }
                }
                try
                {
                    var fullTarget = Path.GetFullPath(targetDir).TrimEnd(Path.DirectorySeparatorChar);
                    var managedRoots = new[] { TextModelsDir, VisionModelsDir, OcrModelsDir }
                        .Select(r => Path.GetFullPath(r).TrimEnd(Path.DirectorySeparatorChar));
                    if (!managedRoots.Any(r => string.Equals(r, fullTarget, StringComparison.OrdinalIgnoreCase))
                        && Directory.GetFileSystemEntries(targetDir).Length == 0)
                    {
                        Directory.Delete(targetDir, false);
                    }
                }
                catch { }
            }
        }
    }

    /// <summary>估算当前已落盘的断点续传字节数（用于在暂停态展示真实进度）。</summary>
    public long GetPartialBytes(ComponentItem item)
    {
        long sum = 0;
        if (string.Equals(item.ArchiveKind, "multi", StringComparison.OrdinalIgnoreCase)
            && item.Files is { Count: > 0 })
        {
            var targetDir = Path.Combine(_baseDir, item.Target);
            for (var i = 0; i < item.Files.Count; i++)
            {
                var dest = Path.Combine(targetDir, item.Files[i].FileName);
                try { if (File.Exists(dest)) sum += new FileInfo(dest).Length; } catch { }
                var part = Path.Combine(_baseDir, $".download-{item.Id}-{i}.part");
                try { if (File.Exists(part)) sum += new FileInfo(part).Length; } catch { }
            }
            return sum;
        }

        var singlePart = Path.Combine(_baseDir, $".download-{item.Id}.part");
        try { if (File.Exists(singlePart)) sum += new FileInfo(singlePart).Length; } catch { }
        return sum;
    }

    /// <summary>安全解压 zip，拦截任意包含 .. 或越界绝对路径的 Zip Slip 恶意条目。</summary>
    public static void ExtractZipSafely(string zipPath, string targetDir)
    {
        var rootFull = Path.GetFullPath(targetDir);
        if (!rootFull.EndsWith(Path.DirectorySeparatorChar))
            rootFull += Path.DirectorySeparatorChar;

        using var archive = ZipFile.OpenRead(zipPath);
        foreach (var entry in archive.Entries)
        {
            var destPath = Path.GetFullPath(Path.Combine(rootFull, entry.FullName));
            if (!destPath.StartsWith(rootFull, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException($"压缩包内存在越界路径，已阻止解压：{entry.FullName}");

            if (string.IsNullOrEmpty(entry.Name))
            {
                Directory.CreateDirectory(destPath);
                continue;
            }

            var parent = Path.GetDirectoryName(destPath);
            if (!string.IsNullOrEmpty(parent))
                Directory.CreateDirectory(parent);
            entry.ExtractToFile(destPath, overwrite: true);
        }
    }
}
