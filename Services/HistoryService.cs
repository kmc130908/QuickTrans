using System.IO;
using System.Text.Json;

namespace QuickTrans.Services;

public sealed class HistoryItem
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public DateTime Time { get; set; } = DateTime.Now;
    public string Source { get; set; } = "";
    public string Result { get; set; } = "";
    public string Target { get; set; } = "";
    public string Mode { get; set; } = "translate";
    public string Engine { get; set; } = "";
}

public sealed class OcrHistoryItem
{
    public string Id { get; set; } = Guid.NewGuid().ToString("N");
    public DateTime Time { get; set; } = DateTime.Now;
    public string Text { get; set; } = "";
    public string Engine { get; set; } = "";
}

/// <summary>
/// 轻量本地翻译历史存储（history.json，最多保留 100 条）与纯 OCR 复制历史存储（ocr_history.json，最多保留 100 条）。
/// 按需读写磁盘，平时不常驻内存；查看历史在独立子进程中打开。
/// </summary>
public static class HistoryService
{
    private const int MaxItems = 100;
    private static readonly object Gate = new();
    private static readonly object OcrGate = new();

    // 浮窗、输入窗、历史窗都是独立进程，进程内的 lock 挡不住并发写。
    // 用系统命名互斥量把「读-改-写」串起来，避免两个进程同一时刻互相覆盖、丢记录。
    private static readonly Mutex CrossProcessGate = new(false, @"Local\QuickTrans_History_v1");
    private static readonly Mutex CrossProcessOcrGate = new(false, @"Local\QuickTrans_OcrHistory_v1");

    private static bool EnterCrossProcess(Mutex mutex)
    {
        try { return mutex.WaitOne(3000); }
        catch (AbandonedMutexException) { return true; }   // 上一个持有者被强杀，锁已经归我们
        catch { return false; }
    }

    private static void ExitCrossProcess(Mutex mutex)
    {
        try { mutex.ReleaseMutex(); } catch { }
    }

    public static string HistoryPath => Path.Combine(AppContext.BaseDirectory, "history.json");
    public static string OcrHistoryPath => Path.Combine(AppContext.BaseDirectory, "ocr_history.json");

    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    public static List<HistoryItem> Load()
    {
        lock (Gate)
        {
            var entered = EnterCrossProcess(CrossProcessGate);
            try { return LoadCore<HistoryItem>(HistoryPath); }
            finally { if (entered) ExitCrossProcess(CrossProcessGate); }
        }
    }

    private static List<T> LoadCore<T>(string path)
    {
        try
        {
            if (!File.Exists(path)) return new List<T>();
            var list = JsonSerializer.Deserialize<List<T>>(File.ReadAllText(path), JsonOpts);
            return list ?? new List<T>();
        }
        catch
        {
            return new List<T>();
        }
    }

    public static void Add(string source, string result, string target, string mode, string engineLabel)
    {
        if (string.IsNullOrWhiteSpace(source) || string.IsNullOrWhiteSpace(result)) return;

        lock (Gate)
        {
            var entered = EnterCrossProcess(CrossProcessGate);
            try
            {
                var list = LoadCore<HistoryItem>(HistoryPath);

                var normSource = source.Length > 2000 ? source[..2000] + "…" : source;
                var normResult = result.Length > 4000 ? result[..4000] + "…" : result;

                // 避免连续保存完全相同的一条
                if (list.Count > 0
                    && string.Equals(list[0].Source, normSource, StringComparison.Ordinal)
                    && string.Equals(list[0].Target, target, StringComparison.Ordinal)
                    && string.Equals(list[0].Mode, mode, StringComparison.Ordinal))
                {
                    list[0].Result = normResult;
                    list[0].Engine = engineLabel;
                    list[0].Time = DateTime.Now;
                }
                else
                {
                    list.Insert(0, new HistoryItem
                    {
                        Time = DateTime.Now,
                        Source = normSource,
                        Result = normResult,
                        Target = target,
                        Mode = mode,
                        Engine = engineLabel,
                    });
                }

                if (list.Count > MaxItems)
                    list.RemoveRange(MaxItems, list.Count - MaxItems);

                SaveCore(HistoryPath, list);
            }
            catch { /* 写盘失败不影响翻译主流程 */ }
            finally { if (entered) ExitCrossProcess(CrossProcessGate); }
        }
    }

    public static void Delete(string id)
    {
        lock (Gate)
        {
            var entered = EnterCrossProcess(CrossProcessGate);
            try
            {
                var list = LoadCore<HistoryItem>(HistoryPath);
                if (list.RemoveAll(x => string.Equals(x.Id, id, StringComparison.Ordinal)) > 0)
                    SaveCore(HistoryPath, list);
            }
            finally { if (entered) ExitCrossProcess(CrossProcessGate); }
        }
    }

    public static void Clear()
    {
        lock (Gate)
        {
            var entered = EnterCrossProcess(CrossProcessGate);
            try { if (File.Exists(HistoryPath)) File.Delete(HistoryPath); } catch { }
            finally { if (entered) ExitCrossProcess(CrossProcessGate); }
        }
    }

    public static List<OcrHistoryItem> LoadOcr()
    {
        lock (OcrGate)
        {
            var entered = EnterCrossProcess(CrossProcessOcrGate);
            try { return LoadCore<OcrHistoryItem>(OcrHistoryPath); }
            finally { if (entered) ExitCrossProcess(CrossProcessOcrGate); }
        }
    }

    public static void AddOcr(string text, string engineLabel)
    {
        if (string.IsNullOrWhiteSpace(text)) return;

        lock (OcrGate)
        {
            var entered = EnterCrossProcess(CrossProcessOcrGate);
            try
            {
                var list = LoadCore<OcrHistoryItem>(OcrHistoryPath);
                var normText = text.Length > 2000 ? text[..2000] + "…" : text;

                if (list.Count > 0 && string.Equals(list[0].Text, normText, StringComparison.Ordinal))
                {
                    list[0].Engine = engineLabel;
                    list[0].Time = DateTime.Now;
                }
                else
                {
                    list.Insert(0, new OcrHistoryItem
                    {
                        Time = DateTime.Now,
                        Text = normText,
                        Engine = engineLabel,
                    });
                }

                if (list.Count > MaxItems)
                    list.RemoveRange(MaxItems, list.Count - MaxItems);

                SaveCore(OcrHistoryPath, list);
            }
            catch { /* 写盘失败不影响 OCR 复制主流程 */ }
            finally { if (entered) ExitCrossProcess(CrossProcessOcrGate); }
        }
    }

    public static void DeleteOcr(string id)
    {
        lock (OcrGate)
        {
            var entered = EnterCrossProcess(CrossProcessOcrGate);
            try
            {
                var list = LoadCore<OcrHistoryItem>(OcrHistoryPath);
                if (list.RemoveAll(x => string.Equals(x.Id, id, StringComparison.Ordinal)) > 0)
                    SaveCore(OcrHistoryPath, list);
            }
            finally { if (entered) ExitCrossProcess(CrossProcessOcrGate); }
        }
    }

    public static void ClearOcr()
    {
        lock (OcrGate)
        {
            var entered = EnterCrossProcess(CrossProcessOcrGate);
            try { if (File.Exists(OcrHistoryPath)) File.Delete(OcrHistoryPath); } catch { }
            finally { if (entered) ExitCrossProcess(CrossProcessOcrGate); }
        }
    }

    private static void SaveCore<T>(string path, List<T> list)
    {
        try
        {
            var tmp = path + ".tmp";
            File.WriteAllText(tmp, JsonSerializer.Serialize(list, JsonOpts));
            File.Move(tmp, path, overwrite: true);
        }
        catch { }
    }
}
