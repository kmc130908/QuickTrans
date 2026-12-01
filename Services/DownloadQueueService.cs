using System.Collections.Concurrent;
using System.IO;
using System.Text.Json;
using QuickTrans.Models;

namespace QuickTrans.Services;

public sealed class DownloadTaskSnapshot
{
    public string Id { get; set; } = "";
    public string Name { get; set; } = "";
    public string VariantLabel { get; set; } = "";
    public string Category { get; set; } = "model";
    /// <summary>downloading | paused | failed</summary>
    public string Status { get; set; } = "downloading";
    public long ReceivedBytes { get; set; }
    public long TotalBytes { get; set; }
    public double Percent { get; set; }
    public double SpeedBytesPerSec { get; set; }
    public string Phase { get; set; } = "";
    public string Error { get; set; } = "";
    public string DownloadSource { get; set; } = "cn";
}

/// <summary>
/// 主进程托管的后台组件/模型下载队列。
/// 支持并发下载、断点续传暂停（保留 .part）、取消清理（删除 .part），
/// 关闭「模型下载与管理」弹窗后仍在后台持续下载，并通过 IPC 同步进度给设置页与下载页。
/// </summary>
public sealed class DownloadQueueService
{
    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        PropertyNameCaseInsensitive = true,
    };

    private sealed class DownloadEntry
    {
        public required ComponentItem Item { get; init; }
        public required DownloadTaskSnapshot Snapshot { get; init; }
        public CancellationTokenSource Cts { get; set; } = new();
        public volatile bool PauseRequested;
        public volatile bool CancelRequested;
        public Task? WorkerTask;
        public long SpeedAnchorTick;
        public long SpeedAnchorBytes;
    }

    private readonly string _baseDir;
    private readonly ComponentManager _manager;
    private readonly ComponentManifest _manifest;
    private readonly ConcurrentDictionary<string, DownloadEntry> _tasks = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>供同进程降级/测试模式共享同一队列（无需 IPC 时生效）。</summary>
    private static DownloadQueueService? _sharedFallback;
    public static DownloadQueueService GetOrCreateShared(string baseDir)
    {
        var cur = _sharedFallback;
        if (cur != null && string.Equals(cur._baseDir, baseDir, StringComparison.OrdinalIgnoreCase))
            return cur;
        var next = new DownloadQueueService(baseDir);
        _sharedFallback = next;
        return next;
    }

    public event Action<string>? ItemCompleted;

    public DownloadQueueService(string baseDir)
    {
        _baseDir = baseDir;
        _manager = new ComponentManager(baseDir);
        _manifest = DefaultManifest.Create();
    }

    private static string CategoryForItem(ComponentItem item)
    {
        if (string.Equals(item.Kind, "ocr-engine", StringComparison.OrdinalIgnoreCase)
            || string.Equals(item.Kind, "ocr-model", StringComparison.OrdinalIgnoreCase))
            return "ocr";
        if (string.Equals(item.Kind, "vision-model", StringComparison.OrdinalIgnoreCase))
            return "vision";
        return "model";
    }

    public List<DownloadTaskSnapshot> GetSnapshots()
    {
        return _tasks.Values
            .Select(e =>
            {
                lock (e.Snapshot)
                {
                    return new DownloadTaskSnapshot
                    {
                        Id = e.Snapshot.Id,
                        Name = e.Snapshot.Name,
                        VariantLabel = e.Snapshot.VariantLabel,
                        Category = e.Snapshot.Category,
                        Status = e.Snapshot.Status,
                        ReceivedBytes = e.Snapshot.ReceivedBytes,
                        TotalBytes = e.Snapshot.TotalBytes,
                        Percent = e.Snapshot.Percent,
                        SpeedBytesPerSec = e.Snapshot.SpeedBytesPerSec,
                        Phase = e.Snapshot.Phase,
                        Error = e.Snapshot.Error,
                        DownloadSource = e.Snapshot.DownloadSource,
                    };
                }
            })
            .OrderBy(s => s.Status == "downloading" ? 0 : s.Status == "paused" ? 1 : 2)
            .ThenBy(s => s.Name, StringComparer.OrdinalIgnoreCase)
            .ToList();
    }

    public string GetSnapshotsJson() => JsonSerializer.Serialize(GetSnapshots(), JsonOpts);

    public bool StartOrResume(string id, string? downloadSource = null)
    {
        var item = _manifest.Components.FirstOrDefault(c => string.Equals(c.Id, id, StringComparison.OrdinalIgnoreCase));
        if (item == null) return false;

        var src = string.Equals(downloadSource, "global", StringComparison.OrdinalIgnoreCase) ? "global" : "cn";

        if (_tasks.TryGetValue(item.Id, out var existing))
        {
            lock (existing.Snapshot)
            {
                if (existing.Snapshot.Status == "downloading" && existing.WorkerTask is { IsCompleted: false })
                    return true;
            }
            try { existing.Cts.Dispose(); } catch { }
        }

        var partial = _manager.GetPartialBytes(item);
        var total = item.SizeBytes > 0 ? item.SizeBytes : 1;
        var pct = partial > 0 && item.SizeBytes > 0 ? Math.Clamp(partial * 100.0 / item.SizeBytes, 0, 99.9) : 0;

        var snap = new DownloadTaskSnapshot
        {
            Id = item.Id,
            Name = LocalizedItemName(item),
            VariantLabel = item.VariantLabel ?? "",
            Category = CategoryForItem(item),
            Status = "downloading",
            ReceivedBytes = partial,
            TotalBytes = item.SizeBytes,
            Percent = pct,
            SpeedBytesPerSec = 0,
            Phase = I18n.T("Str_CompDownloading"),
            Error = "",
            DownloadSource = src,
        };

        var entry = new DownloadEntry
        {
            Item = item,
            Snapshot = snap,
            Cts = new CancellationTokenSource(),
            SpeedAnchorTick = Environment.TickCount64,
            SpeedAnchorBytes = partial,
        };

        _tasks[item.Id] = entry;
        entry.WorkerTask = RunDownloadAsync(entry);
        return true;
    }

    private static string LocalizedItemName(ComponentItem item)
    {
        var k = "Str_CompName_" + item.Id;
        var v = I18n.T(k);
        return string.Equals(v, k, StringComparison.Ordinal) ? item.Name : v;
    }

    private async Task RunDownloadAsync(DownloadEntry entry)
    {
        var item = entry.Item;
        var ct = entry.Cts.Token;

        var progress = new SyncProgress<DownloadProgress>(p =>
        {
            if (ct.IsCancellationRequested) return;
            var now = Environment.TickCount64;
            lock (entry.Snapshot)
            {
                if (entry.Snapshot.Status != "downloading") return;
                var total = p.Total > 1 ? p.Total : (item.SizeBytes > 0 ? item.SizeBytes : p.Total);
                var received = p.Total == 1 && p.Received == 1 && total > 1 ? total : Math.Min(p.Received, Math.Max(total, p.Received));
                entry.Snapshot.ReceivedBytes = received;
                if (total > 0)
                {
                    entry.Snapshot.TotalBytes = total;
                    entry.Snapshot.Percent = Math.Clamp(received * 100.0 / total, 0, 100);
                }
                entry.Snapshot.Phase = p.Phase;

                var dtMs = now - entry.SpeedAnchorTick;
                if (dtMs >= 400)
                {
                    var dBytes = Math.Max(0, received - entry.SpeedAnchorBytes);
                    var instant = dBytes * 1000.0 / dtMs;
                    entry.Snapshot.SpeedBytesPerSec = entry.Snapshot.SpeedBytesPerSec <= 0
                        ? instant
                        : entry.Snapshot.SpeedBytesPerSec * 0.65 + instant * 0.35;
                    entry.SpeedAnchorTick = now;
                    entry.SpeedAnchorBytes = received;
                }
            }
        });

        try
        {
            await _manager.DownloadAsync(item, progress, entry.Snapshot.DownloadSource, ct);
            _tasks.TryRemove(item.Id, out _);
            try { ItemCompleted?.Invoke(item.Id); } catch { }
        }
        catch (OperationCanceledException)
        {
            if (entry.CancelRequested)
            {
                await Task.Delay(80);
                _manager.CleanupPartFiles(item);
                _tasks.TryRemove(item.Id, out _);
            }
            else
            {
                var partial = _manager.GetPartialBytes(item);
                lock (entry.Snapshot)
                {
                    entry.Snapshot.Status = "paused";
                    entry.Snapshot.SpeedBytesPerSec = 0;
                    entry.Snapshot.ReceivedBytes = partial;
                    if (item.SizeBytes > 0)
                    {
                        entry.Snapshot.TotalBytes = item.SizeBytes;
                        entry.Snapshot.Percent = Math.Clamp(partial * 100.0 / item.SizeBytes, 0, 99.9);
                    }
                    entry.Snapshot.Phase = I18n.T("Str_DlPaused");
                }
            }
        }
        catch (Exception ex)
        {
            var partial = _manager.GetPartialBytes(item);
            lock (entry.Snapshot)
            {
                entry.Snapshot.Status = "failed";
                entry.Snapshot.SpeedBytesPerSec = 0;
                entry.Snapshot.ReceivedBytes = partial;
                entry.Snapshot.Error = ex.Message;
                entry.Snapshot.Phase = ex.Message;
            }
        }
    }

    public bool Pause(string id)
    {
        if (!_tasks.TryGetValue(id, out var entry)) return false;
        entry.PauseRequested = true;
        entry.CancelRequested = false;
        lock (entry.Snapshot)
        {
            if (entry.Snapshot.Status == "paused") return true;
            entry.Snapshot.Status = "paused";
            entry.Snapshot.SpeedBytesPerSec = 0;
            entry.Snapshot.Phase = I18n.T("Str_DlPaused");
        }
        try { entry.Cts.Cancel(); } catch { }
        return true;
    }

    public async Task<bool> CancelAsync(string id)
    {
        if (!_tasks.TryGetValue(id, out var entry))
        {
            var item = _manifest.Components.FirstOrDefault(c => string.Equals(c.Id, id, StringComparison.OrdinalIgnoreCase));
            if (item != null) _manager.CleanupPartFiles(item);
            return item != null;
        }

        entry.CancelRequested = true;
        entry.PauseRequested = false;
        try { entry.Cts.Cancel(); } catch { }
        if (entry.WorkerTask != null)
        {
            try { await Task.WhenAny(entry.WorkerTask, Task.Delay(800)); } catch { }
        }
        _manager.CleanupPartFiles(entry.Item);
        _tasks.TryRemove(entry.Item.Id, out _);
        return true;
    }

    public bool Cancel(string id)
    {
        if (!_tasks.TryGetValue(id, out var entry))
        {
            var item = _manifest.Components.FirstOrDefault(c => string.Equals(c.Id, id, StringComparison.OrdinalIgnoreCase));
            if (item != null) _manager.CleanupPartFiles(item);
            return item != null;
        }

        entry.CancelRequested = true;
        entry.PauseRequested = false;
        try { entry.Cts.Cancel(); } catch { }
        if (entry.WorkerTask == null || entry.WorkerTask.IsCompleted)
        {
            _manager.CleanupPartFiles(entry.Item);
            _tasks.TryRemove(entry.Item.Id, out _);
        }
        return true;
    }

    public void Dismiss(string id) => _tasks.TryRemove(id, out _);

    public void PauseAllForShutdown()
    {
        foreach (var entry in _tasks.Values)
        {
            entry.PauseRequested = true;
            entry.CancelRequested = false;
            try { entry.Cts.Cancel(); } catch { }
        }
    }

    /// <summary>同步 Progress 实现，避免后台线程里回调丢失最后一帧。</summary>
    private sealed class SyncProgress<T>(Action<T> handler) : IProgress<T>
    {
        public void Report(T value) => handler(value);
    }

    // ---------- IPC 客户端便捷调用（带无主进程降级兜底） ----------

    public static async Task<List<DownloadTaskSnapshot>> FetchSnapshotsAsync(string baseDir)
    {
        var reply = await AppIpcClient.SendAsync("DL_LIST", connectTimeoutMs: 350);
        if (reply != null && reply.StartsWith("OK\t", StringComparison.Ordinal))
        {
            try
            {
                return JsonSerializer.Deserialize<List<DownloadTaskSnapshot>>(reply[3..], JsonOpts) ?? new();
            }
            catch { }
        }
        return GetOrCreateShared(baseDir).GetSnapshots();
    }

    public static async Task StartAsync(string baseDir, string id, string source)
    {
        var reply = await AppIpcClient.SendAsync($"DL_START\t{id}\t{source}", connectTimeoutMs: 400);
        if (reply != null && reply.StartsWith("OK", StringComparison.Ordinal)) return;
        GetOrCreateShared(baseDir).StartOrResume(id, source);
    }

    public static async Task PauseAsync(string baseDir, string id)
    {
        var reply = await AppIpcClient.SendAsync($"DL_PAUSE\t{id}", connectTimeoutMs: 400);
        if (reply != null && reply.StartsWith("OK", StringComparison.Ordinal)) return;
        GetOrCreateShared(baseDir).Pause(id);
    }

    public static async Task CancelAsync(string baseDir, string id)
    {
        var reply = await AppIpcClient.SendAsync($"DL_CANCEL\t{id}", connectTimeoutMs: 600);
        if (reply != null && reply.StartsWith("OK", StringComparison.Ordinal)) return;
        await GetOrCreateShared(baseDir).CancelAsync(id);
    }

    public static async Task DismissAsync(string baseDir, string id)
    {
        var reply = await AppIpcClient.SendAsync($"DL_DISMISS\t{id}", connectTimeoutMs: 400);
        if (reply != null && reply.StartsWith("OK", StringComparison.Ordinal)) return;
        GetOrCreateShared(baseDir).Dismiss(id);
    }

    public static string FormatSpeed(double bytesPerSec)
    {
        if (bytesPerSec <= 1024) return "";
        if (bytesPerSec >= 1024 * 1024) return $"{bytesPerSec / 1024.0 / 1024.0:F1} MB/s";
        return $"{bytesPerSec / 1024.0:F0} KB/s";
    }

    public static string FormatBytes(long bytes)
    {
        if (bytes <= 0) return "0 MB";
        if (bytes >= 1024L * 1024 * 1024) return $"{bytes / 1024.0 / 1024.0 / 1024.0:F2} GB";
        return $"{bytes / 1024.0 / 1024.0:F1} MB";
    }
}
