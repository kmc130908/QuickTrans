using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using QuickTrans.Models;

namespace QuickTrans.Services;

public sealed record OcrModelSetInfo(
    string DisplayName,
    string DirPath,
    string DetPath,
    string RecPath,
    string? ClsPath,
    long TotalBytes,
    bool IsExternal)
{
    public string SizeText => TotalBytes >= 1024L * 1024 * 1024
        ? $"{TotalBytes / 1024.0 / 1024 / 1024:F2} GB"
        : TotalBytes >= 1024L * 1024
            ? $"{TotalBytes / 1024.0 / 1024:F1} MB"
            : $"{TotalBytes / 1024.0:F0} KB";

    public bool HasCls => !string.IsNullOrWhiteSpace(ClsPath) && File.Exists(ClsPath);
}

/// <summary>
/// 离线 PP-OCR ONNX 独立子进程客户端（纯 CPU，0 显存）：
/// 负责扫描本地/外部 OCR 模型目录、按配置拉起或复用 Named Pipe 常驻子进程，并按闲置秒数自动退出以实现日常 0 内存占用。
/// </summary>
public static class OfflineOcrClient
{
    public const string PipeName = "QuickTrans_OcrWorker_v1";
    private const string WorkerExeName = "QuickTrans.OcrWorker.exe";

    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    private static readonly SemaphoreSlim PipeLock = new(1, 1);

    public static string WorkerExePath(string baseDir) =>
        Path.Combine(baseDir, "ocr-engine", WorkerExeName);

    public static string OcrModelsRoot(string baseDir) =>
        Path.Combine(baseDir, "ocr-models");

    public static bool IsWorkerInstalled(string baseDir) =>
        File.Exists(WorkerExePath(baseDir));

    public static bool IsReady(string baseDir, AppConfig cfg) =>
        IsWorkerInstalled(baseDir) && ResolveSelectedModel(baseDir, cfg) != null;

    public static int EffectiveIdleSeconds(AppConfig cfg) =>
        cfg.PrewarmModel ? -1 : cfg.OcrIdleUnloadSeconds;

    public static OcrModelSetInfo? ResolveSelectedModel(string baseDir, AppConfig cfg)
    {
        var list = ScanOcrModels(baseDir, cfg.CustomOcrModelDirs, cfg.HiddenOcrModels);
        if (list.Count == 0) return null;

        if (!string.IsNullOrWhiteSpace(cfg.SelectedOcrModel))
        {
            var matched = list.FirstOrDefault(m =>
                string.Equals(m.DisplayName, cfg.SelectedOcrModel, StringComparison.OrdinalIgnoreCase)
                || string.Equals(m.DirPath, cfg.SelectedOcrModel, StringComparison.OrdinalIgnoreCase)
                || string.Equals(Path.GetFileName(m.DirPath), cfg.SelectedOcrModel, StringComparison.OrdinalIgnoreCase));
            if (matched != null) return matched;
        }
        return list[0];
    }

    public static List<OcrModelSetInfo> ScanOcrModels(
        string baseDir, IEnumerable<string>? customDirs, IEnumerable<string>? hiddenNames = null)
    {
        var result = new List<OcrModelSetInfo>();
        var seenDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var hidden = hiddenNames != null
            ? new HashSet<string>(hiddenNames, StringComparer.OrdinalIgnoreCase)
            : new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        void TryAddDir(string dir, bool isExternal)
        {
            try
            {
                if (string.IsNullOrWhiteSpace(dir) || !Directory.Exists(dir)) return;
                var full = Path.GetFullPath(dir).TrimEnd(Path.DirectorySeparatorChar);
                if (!seenDirs.Add(full)) return;

                var info = InspectOcrModelDir(full, isExternal);
                if (info == null) return;
                if (!isExternal && hidden.Contains(info.DisplayName)) return;
                result.Add(info);
            }
            catch { }
        }

        var root = OcrModelsRoot(baseDir);
        if (Directory.Exists(root))
        {
            TryAddDir(root, isExternal: false);
            try
            {
                foreach (var sub in Directory.GetDirectories(root))
                    TryAddDir(sub, isExternal: false);
            }
            catch { }
        }

        if (customDirs != null)
        {
            foreach (var dir in customDirs)
                TryAddDir(dir, isExternal: true);
        }

        return result;
    }

    public static OcrModelSetInfo? InspectOcrModelDir(string dir, bool isExternal)
    {
        if (!Directory.Exists(dir)) return null;
        var onnx = Directory.GetFiles(dir, "*.onnx", SearchOption.TopDirectoryOnly);
        if (onnx.Length < 2) return null;

        var det = onnx.FirstOrDefault(f => Path.GetFileName(f).Contains("det", StringComparison.OrdinalIgnoreCase));
        var rec = onnx.FirstOrDefault(f => Path.GetFileName(f).Contains("rec", StringComparison.OrdinalIgnoreCase));
        if (det == null || rec == null) return null;

        var cls = onnx.FirstOrDefault(f => Path.GetFileName(f).Contains("cls", StringComparison.OrdinalIgnoreCase));
        long bytes = 0;
        foreach (var f in onnx)
        {
            try { bytes += new FileInfo(f).Length; } catch { }
        }

        var folder = Path.GetFileName(dir.TrimEnd(Path.DirectorySeparatorChar));
        var recName = Path.GetFileName(rec);
        var displayName = folder.ToLowerInvariant() switch
        {
            "ppocr-v5-mobile" => I18n.T("Str_OcrModelMobileName"),
            "ppocr-v5-server-rec" => I18n.T("Str_OcrModelServerName"),
            _ when recName.Contains("server", StringComparison.OrdinalIgnoreCase) => I18n.Format("Str_OcrModelCustomHigh", folder),
            _ => folder,
        };

        return new OcrModelSetInfo(displayName, dir, det, rec, cls, bytes, isExternal);
    }

    /// <summary>按需扫描常见下载/缓存目录，发现同时包含 *det*.onnx 与 *rec*.onnx 的 OCR 模型目录。</summary>
    public static List<string> AutoScanExternalOcrDirs(string internalRoot, IEnumerable<string>? existingCustomDirs)
    {
        var found = new List<string>();
        var known = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (existingCustomDirs != null)
        {
            foreach (var d in existingCustomDirs)
            {
                try { if (!string.IsNullOrWhiteSpace(d)) known.Add(Path.GetFullPath(d).TrimEnd(Path.DirectorySeparatorChar)); }
                catch { }
            }
        }
        var internalFull = Path.GetFullPath(internalRoot).TrimEnd(Path.DirectorySeparatorChar);

        var roots = new[]
        {
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Downloads"),
            Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".cache", "modelscope", "hub", "models", "RapidAI", "RapidOCR", "onnx"),
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "RapidOCR"),
        };

        foreach (var root in roots)
        {
            if (!Directory.Exists(root)) continue;
            ScanDepth(root, 0, 3);
        }

        void ScanDepth(string dir, int depth, int maxDepth)
        {
            if (depth > maxDepth) return;
            try
            {
                var full = Path.GetFullPath(dir).TrimEnd(Path.DirectorySeparatorChar);
                if (!full.StartsWith(internalFull, StringComparison.OrdinalIgnoreCase)
                    && !known.Contains(full)
                    && InspectOcrModelDir(full, isExternal: true) != null)
                {
                    known.Add(full);
                    found.Add(full);
                }

                if (depth == maxDepth) return;
                foreach (var sub in Directory.GetDirectories(dir))
                {
                    var name = Path.GetFileName(sub);
                    if (name.StartsWith('.') || string.Equals(name, "Windows", StringComparison.OrdinalIgnoreCase))
                        continue;
                    ScanDepth(sub, depth + 1, maxDepth);
                }
            }
            catch { }
        }

        return found;
    }

    public static async Task<(bool Ok, string Text, string Error)> RecognizeBitmapAsync(
        Bitmap bmp, string baseDir, AppConfig cfg, CancellationToken ct = default)
    {
        var workerExe = WorkerExePath(baseDir);
        if (!File.Exists(workerExe))
            return (false, "", I18n.T("Str_OcrErrNoWorker"));

        var model = ResolveSelectedModel(baseDir, cfg);
        if (model == null)
            return (false, "", I18n.T("Str_OcrErrNoModel"));

        var tempImg = Path.Combine(Path.GetTempPath(), $"qt_ocr_{Guid.NewGuid():N}.png");
        try
        {
            bmp.Save(tempImg, ImageFormat.Png);

            var effIdle = EffectiveIdleSeconds(cfg);
            var useClsArg = cfg.OcrUseCls ? "1" : "0";
            if (effIdle == 0)
            {
                return await RunOnceAsync(workerExe, model.DirPath, useClsArg, tempImg, ct);
            }

            // -1 表示一直保留（对应 worker --idle-seconds=0，禁用闲置定时退出）
            var pipeIdleSec = effIdle < 0 ? 0 : effIdle;
            return await RunViaPipeAsync(workerExe, model.DirPath, cfg.OcrUseCls, pipeIdleSec, tempImg, ct);
        }
        catch (Exception ex)
        {
            return (false, "", I18n.Format("Str_OcrErrCallFail", ex.Message));
        }
        finally
        {
            try { if (File.Exists(tempImg)) File.Delete(tempImg); } catch { }
        }
    }

    /// <summary>按当前配置预热离线 OCR 子进程，便于首次截图即享毫秒级响应。</summary>
    public static async Task<(bool Ok, string Message)> PrewarmWorkerAsync(
        string baseDir, AppConfig cfg, CancellationToken ct = default)
    {
        var workerExe = WorkerExePath(baseDir);
        if (!File.Exists(workerExe))
            return (false, "未安装 ocr-engine");

        var model = ResolveSelectedModel(baseDir, cfg);
        if (model == null)
            return (false, "未找到离线 OCR 模型");

        var effIdle = EffectiveIdleSeconds(cfg);
        if (effIdle == 0)
            return (true, "OCR 配置为用完即退，跳过常驻预热");

        await PipeLock.WaitAsync(ct);
        try
        {
            var ping = await TrySendPipeJsonAsync("{\"cmd\":\"ping\"}", connectTimeoutMs: 250, ct);
            if (ping != null) return (true, "OCR 子进程已就绪");

            var pipeIdleSec = effIdle < 0 ? 0 : effIdle;
            var psi = new ProcessStartInfo(workerExe)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                WorkingDirectory = Path.GetDirectoryName(workerExe) ?? AppContext.BaseDirectory,
            };
            psi.ArgumentList.Add($"--pipe={PipeName}");
            psi.ArgumentList.Add($"--idle-seconds={pipeIdleSec}");
            psi.ArgumentList.Add($"--model-dir={model.DirPath}");
            psi.ArgumentList.Add($"--use-cls={(cfg.OcrUseCls ? "1" : "0")}");

            Process.Start(psi)?.Dispose();

            for (var attempt = 0; attempt < 20; attempt++)
            {
                var reply = await TrySendPipeJsonAsync("{\"cmd\":\"ping\"}", connectTimeoutMs: 400, ct);
                if (reply != null) return (true, "OCR 预热完成");
                await Task.Delay(150, ct);
            }
            return (false, "OCR 预热超时");
        }
        catch (Exception ex)
        {
            return (false, ex.Message);
        }
        finally
        {
            PipeLock.Release();
        }
    }

    private static async Task<(bool Ok, string Text, string Error)> RunOnceAsync(
        string workerExe, string modelDir, string useClsArg, string imgPath, CancellationToken ct)
    {
        var psi = new ProcessStartInfo(workerExe)
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8,
            WorkingDirectory = Path.GetDirectoryName(workerExe) ?? AppContext.BaseDirectory,
        };
        psi.ArgumentList.Add("--once");
        psi.ArgumentList.Add($"--model-dir={modelDir}");
        psi.ArgumentList.Add($"--use-cls={useClsArg}");
        psi.ArgumentList.Add($"--image={imgPath}");

        using var proc = Process.Start(psi);
        if (proc == null) return (false, "", "无法启动离线 OCR 子进程");

        var stdoutTask = proc.StandardOutput.ReadToEndAsync(ct);
        var stderrTask = proc.StandardError.ReadToEndAsync(ct);
        try
        {
            await Task.WhenAll(stdoutTask, stderrTask);
            await proc.WaitForExitAsync(ct);
        }
        catch (OperationCanceledException)
        {
            try { if (!proc.HasExited) proc.Kill(entireProcessTree: true); } catch { }
            throw;
        }
        var stdout = stdoutTask.Result;
        var stderr = stderrTask.Result;

        var line = stdout.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries).LastOrDefault();
        if (string.IsNullOrWhiteSpace(line))
            return (false, "", string.IsNullOrWhiteSpace(stderr) ? "离线 OCR 未返回结果" : stderr.Trim());

        return ParseWorkerReply(line);
    }

    private static async Task<(bool Ok, string Text, string Error)> RunViaPipeAsync(
        string workerExe, string modelDir, bool useCls, int idleSeconds, string imgPath, CancellationToken ct)
    {
        await PipeLock.WaitAsync(ct);
        try
        {
            var needRestart = false;
            var ping = await TrySendPipeJsonAsync("{\"cmd\":\"ping\"}", connectTimeoutMs: 250, ct);
            if (ping != null)
            {
                try
                {
                    using var doc = JsonDocument.Parse(ping);
                    var curDir = doc.RootElement.TryGetProperty("modelDir", out var md) ? md.GetString() : "";
                    var curCls = doc.RootElement.TryGetProperty("useCls", out var uc) && uc.GetBoolean();
                    if (!string.Equals(curDir, modelDir, StringComparison.OrdinalIgnoreCase) || curCls != useCls)
                        needRestart = true;
                }
                catch { needRestart = true; }
            }

            if (needRestart)
            {
                await ShutdownWorkerAsync();
                ping = null;
                await Task.Delay(120, ct);
            }

            if (ping == null)
            {
                var psi = new ProcessStartInfo(workerExe)
                {
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    WorkingDirectory = Path.GetDirectoryName(workerExe) ?? AppContext.BaseDirectory,
                };
                psi.ArgumentList.Add($"--pipe={PipeName}");
                psi.ArgumentList.Add($"--idle-seconds={idleSeconds}");
                psi.ArgumentList.Add($"--model-dir={modelDir}");
                psi.ArgumentList.Add($"--use-cls={(useCls ? "1" : "0")}");

                Process.Start(psi)?.Dispose();
            }

            var reqJson = JsonSerializer.Serialize(new { cmd = "ocr", image = imgPath }, JsonOpts);
            for (var attempt = 0; attempt < 15; attempt++)
            {
                var reply = await TrySendPipeJsonAsync(reqJson, connectTimeoutMs: 500, ct);
                if (reply != null)
                    return ParseWorkerReply(reply);

                await Task.Delay(150, ct);
            }

            return (false, "", "离线 OCR 子进程响应超时");
        }
        finally
        {
            PipeLock.Release();
        }
    }

    private static async Task<string?> TrySendPipeJsonAsync(string jsonLine, int connectTimeoutMs, CancellationToken ct)
    {
        try
        {
            await using var pipe = new NamedPipeClientStream(".", PipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
            await pipe.ConnectAsync(connectTimeoutMs, ct).ConfigureAwait(false);
            await using var writer = new StreamWriter(pipe, new UTF8Encoding(false), bufferSize: 1024, leaveOpen: true) { AutoFlush = true };
            using var reader = new StreamReader(pipe, Encoding.UTF8, detectEncodingFromByteOrderMarks: false, bufferSize: 1024, leaveOpen: true);

            await writer.WriteLineAsync(jsonLine).ConfigureAwait(false);
            return await reader.ReadLineAsync(ct).ConfigureAwait(false);
        }
        catch
        {
            return null;
        }
    }

    public static async Task ShutdownWorkerAsync()
    {
        try { await TrySendPipeJsonAsync("{\"cmd\":\"quit\"}", connectTimeoutMs: 250, CancellationToken.None); }
        catch { }
    }

    private static (bool Ok, string Text, string Error) ParseWorkerReply(string json)
    {
        try
        {
            using var doc = JsonDocument.Parse(json);
            var root = doc.RootElement;
            var ok = root.TryGetProperty("ok", out var okProp) && okProp.GetBoolean();
            var text = root.TryGetProperty("text", out var txtProp) ? (txtProp.GetString() ?? "") : "";
            var err = root.TryGetProperty("error", out var errProp) ? (errProp.GetString() ?? "") : "";

            if (ok && string.IsNullOrWhiteSpace(text))
                return (false, "", "离线 OCR 未检测到文字");

            return ok ? (true, text.Trim(), "") : (false, "", string.IsNullOrWhiteSpace(err) ? "离线 OCR 识别失败" : err);
        }
        catch (Exception ex)
        {
            return (false, "", "解析离线 OCR 输出失败：" + ex.Message);
        }
    }
}
