using System.Collections.Concurrent;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Text.Json;
using System.Windows;

namespace QuickTrans.Services;

/// <summary>
/// 轻量级多语言本地化服务：内嵌 zh-CN / zh-TW / en / ja / ko 五套 JSON 词条表，
/// 写入 Application/Window Resources 以支持 {DynamicResource Str_...} 即时切换，零外部卫星 DLL 开销。
/// </summary>
public static class I18n
{
    public static readonly string[] SupportedCodes = { "zh-CN", "zh-TW", "en", "ja", "ko" };

    private static readonly ConcurrentDictionary<string, Dictionary<string, string>> Cache =
        new(StringComparer.OrdinalIgnoreCase);

    private static readonly ConcurrentDictionary<(string Code, int ThreadId), ResourceDictionary> DictCache = new();
    private const string I18nDictMarker = "__QuickTransI18nCode";

    private static Dictionary<string, string>? _fallback;
    private static Dictionary<string, string>? _current;

    public static string CurrentCode { get; private set; } = "zh-CN";

    public static string ResolveLanguageCode(string? setting)
    {
        if (!string.IsNullOrWhiteSpace(setting))
        {
            var s = setting.Trim().ToLowerInvariant();
            switch (s)
            {
                case "zh-cn":
                case "zh_cn":
                case "zh-hans":
                case "chinesesimplified":
                    return "zh-CN";
                case "zh-tw":
                case "zh_tw":
                case "zh-hk":
                case "zh-mo":
                case "zh-hant":
                case "chinesetraditional":
                    return "zh-TW";
                case "en":
                case "en-us":
                case "en-gb":
                case "english":
                    return "en";
                case "ja":
                case "ja-jp":
                case "japanese":
                    return "ja";
                case "ko":
                case "ko-kr":
                case "korean":
                    return "ko";
            }
        }

        var ui = CultureInfo.CurrentUICulture.Name.ToLowerInvariant();
        if (ui.StartsWith("zh-tw") || ui.StartsWith("zh-hk") || ui.StartsWith("zh-mo") || ui.Contains("hant"))
            return "zh-TW";
        if (ui.StartsWith("zh"))
            return "zh-CN";
        if (ui.StartsWith("ja"))
            return "ja";
        if (ui.StartsWith("ko"))
            return "ko";
        return "en";
    }

    public static string NormalizeSetting(string? setting)
    {
        if (string.IsNullOrWhiteSpace(setting) || string.Equals(setting, "auto", StringComparison.OrdinalIgnoreCase))
            return "auto";
        return ResolveLanguageCode(setting);
    }

    public static string DefaultTargetLanguageForUi(string? uiCode) => ResolveLanguageCode(uiCode) switch
    {
        "zh-TW" => "繁体中文",
        "en" => "英语",
        "ja" => "日语",
        "ko" => "韩语",
        _ => "简体中文",
    };

    public static List<string> DefaultQuickLanguagesForUi(string? uiCode) => ResolveLanguageCode(uiCode) switch
    {
        "zh-TW" => new List<string> { "繁体中文", "简体中文", "英语", "日语" },
        "en" => new List<string> { "英语", "简体中文", "日语", "法语" },
        "ja" => new List<string> { "日语", "简体中文", "英语", "韩语" },
        "ko" => new List<string> { "韩语", "简体中文", "英语", "日语" },
        _ => new List<string> { "简体中文", "英语", "日语", "韩语" },
    };

    public static void PrewarmAllTablesAsync()
    {
        _ = Task.Run(() =>
        {
            try
            {
                foreach (var code in SupportedCodes)
                    _ = LoadTable(code);
            }
            catch { }
        });
    }

    public static void PrewarmDictionaryOnUiThread(string code)
    {
        try
        {
            var resolved = ResolveLanguageCode(code);
            _ = BuildMergedDictionary(resolved);
        }
        catch { }
    }

    public static Dictionary<string, string> LoadTableForTest(string code)
    {
        var normalized = ResolveLanguageCode(code);
        return new Dictionary<string, string>(LoadTable(normalized), StringComparer.Ordinal);
    }

    private static Dictionary<string, string> LoadTable(string code)
    {
        return Cache.GetOrAdd(code, c =>
        {
            var asm = typeof(I18n).Assembly;
            var resName = asm.GetManifestResourceNames()
                .FirstOrDefault(n => n.EndsWith($".{c}.json", StringComparison.OrdinalIgnoreCase));
            if (resName == null)
                return new Dictionary<string, string>(StringComparer.Ordinal);

            using var stream = asm.GetManifestResourceStream(resName);
            if (stream == null)
                return new Dictionary<string, string>(StringComparer.Ordinal);

            using var reader = new StreamReader(stream);
            var json = reader.ReadToEnd();
            return JsonSerializer.Deserialize<Dictionary<string, string>>(json)
                   ?? new Dictionary<string, string>(StringComparer.Ordinal);
        });
    }

    private static ResourceDictionary BuildMergedDictionary(string resolved)
    {
        return DictCache.GetOrAdd((resolved, Environment.CurrentManagedThreadId), key =>
        {
            var fallback = _fallback ??= LoadTable("zh-CN");
            var table = LoadTable(key.Code);
            var dict = new ResourceDictionary();
            dict[I18nDictMarker] = key.Code;

            foreach (var kv in fallback)
            {
                dict[kv.Key] = table.TryGetValue(kv.Key, out var localized) && !string.IsNullOrEmpty(localized)
                    ? localized
                    : kv.Value;
            }
            foreach (var kv in table)
            {
                dict[kv.Key] = kv.Value;
            }
            return dict;
        });
    }

    private static void SwapLanguageDictionary(ResourceDictionary target, ResourceDictionary nextDict, string resolved)
    {
        var merged = target.MergedDictionaries;
        for (var i = 0; i < merged.Count; i++)
        {
            if (merged[i].Contains(I18nDictMarker))
            {
                if (Equals(merged[i][I18nDictMarker], resolved))
                    return;
                merged[i] = nextDict;
                return;
            }
        }
        merged.Add(nextDict);
    }

    public static void Apply(string? setting, ResourceDictionary? extraResources = null)
    {
        var resolved = ResolveLanguageCode(setting);
        var fallback = _fallback ??= LoadTable("zh-CN");
        var table = LoadTable(resolved);
        CurrentCode = resolved;
        _current = table;

        var appResources = Application.Current?.Resources;
        if (appResources != null)
        {
            // Defensively drop any stale direct overrides so MergedDictionaries always wins
            if (appResources.Contains("Str_CtxCut")) appResources.Remove("Str_CtxCut");
            if (appResources.Contains("Str_CtxCopy")) appResources.Remove("Str_CtxCopy");
            if (appResources.Contains("Str_CtxPaste")) appResources.Remove("Str_CtxPaste");
            if (appResources.Contains("Str_CtxSelectAll")) appResources.Remove("Str_CtxSelectAll");

            var nextDict = BuildMergedDictionary(resolved);
            SwapLanguageDictionary(appResources, nextDict, resolved);
            return;
        }

        if (extraResources != null)
        {
            var nextDict = BuildMergedDictionary(resolved);
            SwapLanguageDictionary(extraResources, nextDict, resolved);
        }
    }

    public static string T(string key)
    {
        if (_current == null)
        {
            _fallback ??= LoadTable("zh-CN");
            _current = LoadTable(CurrentCode);
        }

        if (_current.TryGetValue(key, out var value) && !string.IsNullOrEmpty(value))
            return value;
        if (_fallback != null && _fallback.TryGetValue(key, out var fb))
            return fb;
        return key;
    }

    public static string Format(string key, params object[] args)
    {
        var fmt = T(key);
        try
        {
            return string.Format(CultureInfo.CurrentCulture, fmt, args);
        }
        catch
        {
            return fmt;
        }
    }

    public static string LangDisplayName(string? canonicalName)
    {
        var key = canonicalName switch
        {
            "简体中文" => "Str_Lang_ZhCn",
            "繁体中文" or "繁體中文" => "Str_Lang_ZhTw",
            "英语" => "Str_Lang_En",
            "日语" => "Str_Lang_Ja",
            "韩语" => "Str_Lang_Ko",
            "法语" => "Str_Lang_Fr",
            "德语" => "Str_Lang_De",
            "西班牙语" => "Str_Lang_Es",
            "俄语" => "Str_Lang_Ru",
            "葡萄牙语" => "Str_Lang_Pt",
            "意大利语" => "Str_Lang_It",
            "阿拉伯语" => "Str_Lang_Ar",
            "泰语" => "Str_Lang_Th",
            "越南语" => "Str_Lang_Vi",
            _ => "",
        };
        return string.IsNullOrEmpty(key) ? (canonicalName ?? "") : T(key);
    }

    public static string LangShortLabel(string? canonicalName)
    {
        var key = canonicalName switch
        {
            "简体中文" => "Str_LangShort_ZhCn",
            "繁体中文" or "繁體中文" => "Str_LangShort_ZhTw",
            "英语" => "Str_LangShort_En",
            "日语" => "Str_LangShort_Ja",
            "韩语" => "Str_LangShort_Ko",
            "法语" => "Str_LangShort_Fr",
            "德语" => "Str_LangShort_De",
            "西班牙语" => "Str_LangShort_Es",
            "俄语" => "Str_LangShort_Ru",
            "葡萄牙语" => "Str_LangShort_Pt",
            "意大利语" => "Str_LangShort_It",
            "阿拉伯语" => "Str_LangShort_Ar",
            "泰语" => "Str_LangShort_Th",
            "越南语" => "Str_LangShort_Vi",
            _ => "",
        };
        if (!string.IsNullOrEmpty(key)) return T(key);
        var s = canonicalName ?? "";
        return s.Length > 2 ? s[..2] : s;
    }
}
