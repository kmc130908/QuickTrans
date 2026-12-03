using System.IO;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace QuickTrans.Models;

/// <summary>配置保存在 exe 同目录 config.json，整个软件目录可以直接搬走。</summary>
public sealed class AppConfig
{
    /// <summary>全局热键，例如 "Ctrl+Q"、"Alt+T"。</summary>
    public string Hotkey { get; set; } = "Ctrl+Q";

    /// <summary>截图 OCR 热键。</summary>
    public string OcrHotkey { get; set; } = "Alt+S";

    /// <summary>纯 OCR 复制文字热键（留空表示禁用）。</summary>
    public string OcrCopyHotkey { get; set; } = "Alt+C";

    /// <summary>纯 OCR 复制完成后是否显示极简半透明胶囊提示。</summary>
    public bool OcrCopyToastEnabled { get; set; } = true;

    /// <summary>纯 OCR 复制胶囊提示停留时长（1.0 / 1.5 / 3.0 秒）。</summary>
    public double OcrCopyToastSeconds { get; set; } = 1.5;

    /// <summary>纯 OCR 复制是否智能合并换行（false=保留屏幕原始分行）。</summary>
    public bool OcrCopyJoinLines { get; set; } = false;

    /// <summary>是否将纯 OCR 复制记录保存到独立的 ocr_history.json。</summary>
    public bool OcrCopyHistoryEnabled { get; set; } = true;

    /// <summary>本地大模型（纯文本 / 视觉一体）自动卸载后是否弹出胶囊提示。</summary>
    public bool ModelUnloadToastEnabled { get; set; } = true;

    /// <summary>模型卸载胶囊提示停留时长（1.0 / 1.5 / 3.0 秒）。</summary>
    public double ModelUnloadToastSeconds { get; set; } = 1.5;

    /// <summary>一键替换翻译热键（翻译选中文字并直接粘贴替换原文）。</summary>
    public string ReplaceHotkey { get; set; } = "Alt+R";

    /// <summary>是否在快速连按两次 Ctrl+C 时自动触发划词翻译。</summary>
    public bool DoubleCtrlCEnabled { get; set; } = false;

    /// <summary>是否自动合并 PDF/文档划词与截图中的多余单行换行。</summary>
    public bool SmartJoinLines { get; set; } = true;

    /// <summary>选中单个英文单词时自动进入词典模式（输出音标、词性、释义和例句）。仅本地模型与 OpenAI 接口生效。</summary>
    public bool WordDictEnabled { get; set; } = true;

    /// <summary>界面主题：system = 跟随系统，light = 浅色，dark = 深色。</summary>
    public string Theme { get; set; } = "system";

    /// <summary>是否保存最近翻译历史记录（最多 100 条，本地 history.json）。</summary>
    public bool HistoryEnabled { get; set; } = true;

    /// <summary>全屏游戏时自动屏蔽翻译热键（独占全屏与无边框全屏游戏）。</summary>
    public bool DndFullscreenGame { get; set; } = false;

    /// <summary>全屏视频时自动屏蔽翻译热键（浏览器及常见视频播放器全屏）。</summary>
    public bool DndFullscreenVideo { get; set; } = false;

    /// <summary>是否启用应用黑名单（黑名单程序在前台时屏蔽翻译热键）。</summary>
    public bool DndBlacklistEnabled { get; set; } = true;

    /// <summary>黑名单进程名列表（不区分大小写，如 "Weixin" / "YuanShen"）。</summary>
    public List<string> DndBlacklistProcesses { get; set; } = new();

    /// <summary>翻译通道：local = 本地模型，api = 自定义在线接口。</summary>
    public string Engine { get; set; } = "local";

    /// <summary>本地模式工作方式：text_ocr = 纯文本翻译模型 + 截图 OCR；vision = 视觉一体模型 (.gguf + mmproj)。</summary>
    public string LocalWorkMode { get; set; } = "text_ocr";

    /// <summary>当前选中的本地纯文本模型文件名（text-models 目录下的 .gguf，或自定义路径模型名）。</summary>
    public string SelectedModel { get; set; } = "";

    /// <summary>当前选中的本地视觉一体模型显示名（vision-models 目录或自定义配对模型）。</summary>
    public string SelectedVisionModel { get; set; } = "";

    /// <summary>用户手动添加的外部 .gguf 模型完整路径（可位于电脑任意目录）。</summary>
    public List<string> CustomModelPaths { get; set; } = new();

    /// <summary>用户手动配对的本地视觉模型（主模型 .gguf + mmproj*.gguf），支持文字与截图直接识别翻译。</summary>
    public List<VisionModelEntry> CustomVisionModels { get; set; } = new();

    /// <summary>从列表「移除」隐藏的目录内模型名称（不删本地文件，点「刷新」清空恢复）。</summary>
    public List<string> HiddenTextModels { get; set; } = new();

    public List<string> HiddenVisionModels { get; set; } = new();

    public List<string> HiddenOcrModels { get; set; } = new();

    /// <summary>组件下载渠道偏好：cn = 国内源优先（魔搭 / HF 镜像 / ghfast），global = 国际源优先（HF / GitHub / modelscope.ai）。</summary>
    public string DownloadSource { get; set; } = "cn";

    /// <summary>下载与管理窗口各分类排序方式：recommended / size_asc / size_desc / name_asc。</summary>
    public string CompSortText { get; set; } = "recommended";
    public string CompSortOcr { get; set; } = "recommended";
    public string CompSortVision { get; set; } = "recommended";

    /// <summary>截图 OCR 引擎策略：system = 仅系统 OCR，smart = 系统优先+失败/手动走离线，offline = 始终离线 PP-OCR。</summary>
    public string OcrEngineMode { get; set; } = "system";

    /// <summary>当前选中的离线 OCR 模型集显示名。</summary>
    public string SelectedOcrModel { get; set; } = "";

    /// <summary>用户手动添加或扫描到的外部离线 OCR 模型目录列表。</summary>
    public List<string> CustomOcrModelDirs { get; set; } = new();

    /// <summary>离线 OCR 是否启用文字方向分类（cls），支持竖排与倒置文字。</summary>
    public bool OcrUseCls { get; set; } = true;

    /// <summary>离线 OCR 子进程闲置自动退出秒数；0 表示每次识别完立即退出，-1 表示一直保留不退出。</summary>
    public int OcrIdleUnloadSeconds { get; set; } = 30;

    /// <summary>界面显示语言：auto = 跟随系统，或 zh-CN / zh-TW / en / ja / ko。</summary>
    public string UiLanguage { get; set; } = "auto";

    /// <summary>模型列表排序方式：size_desc / size_asc / name_asc / name_desc。</summary>
    public string ModelSortOrder { get; set; } = "size_desc";

    /// <summary>视觉模型列表排序方式：size_desc / size_asc / name_asc / name_desc。</summary>
    public string VisionModelSortOrder { get; set; } = "size_desc";

    /// <summary>OCR 模型列表排序方式：size_desc / size_asc / name_asc / name_desc。</summary>
    public string OcrModelSortOrder { get; set; } = "size_desc";

    /// <summary>卸载到 GPU 的层数，999 表示全部。</summary>
    public int GpuLayers { get; set; } = 999;

    /// <summary>是否用 GPU 推理。关闭后纯 CPU 跑，不占显存但慢很多。</summary>
    public bool UseGpu { get; set; } = true;

    /// <summary>上下文长度。划词场景 4096 足够，开大会多吃显存。</summary>
    public int ContextSize { get; set; } = 4096;

    /// <summary>文本模式模型卸载策略：never = 常驻，onPopupClose = 浮窗关闭即卸载，afterMinutes = 闲置 N 分钟后卸载。</summary>
    public string UnloadPolicy { get; set; } = "never";

    /// <summary>文本模式闲置卸载的分钟数，0.5 为最小单位。</summary>
    public double UnloadMinutes { get; set; } = 5.0;

    /// <summary>视觉一体模式独立卸载策略：never / onPopupClose / afterMinutes。</summary>
    public string VisionUnloadPolicy { get; set; } = "never";

    /// <summary>视觉一体模式闲置卸载分钟数，0.5 为最小单位。</summary>
    public double VisionUnloadMinutes { get; set; } = 5.0;

    [JsonIgnore]
    public bool IsVisionWorkMode => string.Equals(LocalWorkMode, "vision", StringComparison.OrdinalIgnoreCase);

    [JsonIgnore]
    public string ActiveLocalModelName => IsVisionWorkMode ? SelectedVisionModel : SelectedModel;

    [JsonIgnore]
    public string ActiveUnloadPolicy => IsVisionWorkMode ? VisionUnloadPolicy : UnloadPolicy;

    [JsonIgnore]
    public double ActiveUnloadMinutes => IsVisionWorkMode ? VisionUnloadMinutes : UnloadMinutes;

    /// <summary>自定义接口的 Base URL，例如 https://api.deepseek.com/v1</summary>
    /// <summary>在线接口类型：openai / baidu / youdao / google。</summary>
    public string ApiType { get; set; } = "openai";

    public string ApiBaseUrl { get; set; } = "";

    /// <summary>保存的多套接口配置，切换时把选中的一套写进上面的字段。</summary>
    public List<ApiProfile> ApiProfiles { get; set; } = new();

    /// <summary>当前选中的配置名，空表示还没保存过任何一套。</summary>
    public string ActiveProfile { get; set; } = "";

    public string ApiKey { get; set; } = "";

    public string ApiModel { get; set; } = "";

    /// <summary>默认目标语言。</summary>
    public string TargetLanguage { get; set; } = "简体中文";

    /// <summary>当选中内容已经是默认目标语言时，反向翻译成的目标语言；为空表示不自动反向翻译。</summary>
    public string SecondaryTargetLanguage { get; set; } = "英语";

    /// <summary>兼容旧配置标志：根据 SecondaryTargetLanguage 是否非空自动同步。</summary>
    public bool AutoDirection { get; set; } = true;

    /// <summary>浮窗上快速切换的语言按钮。</summary>
    public List<string> QuickLanguages { get; set; } = new() { "简体中文", "英语", "日语", "韩语" };

    public double PopupWidth { get; set; } = 580;

    /// <summary>浮窗原文区域最大高度（像素），超出后支持平滑滚动。</summary>
    public double PopupSourceMaxHeight { get; set; } = 96;

    /// <summary>浮窗译文区域最大高度（像素），超出后支持平滑滚动。</summary>
    public double PopupResultMaxHeight { get; set; } = 400;

    /// <summary>全局界面字体缩放倍率（0.85–1.35，1.0 为默认舒适字号）。</summary>
    public double UiFontScale { get; set; } = 1.0;

    /// <summary>切到其它窗口后是否自动关闭浮窗。</summary>
    public bool PopupAutoClose { get; set; } = true;

    /// <summary>切走窗口后自动关闭前等待的秒数。0 表示切走立即关闭。</summary>
    public int PopupAutoCloseSeconds { get; set; } = 5;

    /// <summary>切走窗口后，鼠标仍停在浮窗上时是否暂停倒计时（true=悬停暂停，false=严格按秒数关）。</summary>
    public bool PopupAutoClosePauseOnHover { get; set; } = true;

    /// <summary>定时自动关闭：不管切不切窗口，浮窗显示指定秒数后自动关闭。</summary>
    public bool PopupTimedCloseEnabled { get; set; } = false;

    /// <summary>定时自动关闭的秒数。</summary>
    public int PopupTimedCloseSeconds { get; set; } = 30;

    /// <summary>托盘图标样式，1-4 对应 assets 里的四套图标。</summary>
    public int TrayIconStyle { get; set; } = 1;

    /// <summary>是否已提示过"缺组件去下载"，避免每次启动都弹窗。</summary>
    public bool ComponentHintShown { get; set; }

    /// <summary>手动启动（非开机自启）时是否自动弹出设置页，让用户确认软件已启动。</summary>
    public bool ShowSettingsOnStartup { get; set; } = true;

    /// <summary>是否已看过首次使用引导。</summary>
    public bool WelcomeShown { get; set; }

    /// <summary>是否随系统启动。</summary>
    public bool AutoStart { get; set; }

    // ---------- 朗读 ----------

    /// <summary>是否在浮窗上显示朗读按钮。</summary>
    public bool TtsEnabled { get; set; } = true;

    /// <summary>中文音色（系统语音的显示名，如 Microsoft Huihui）。</summary>
    public string TtsVoiceZh { get; set; } = "Microsoft Huihui";

    /// <summary>英文音色。</summary>
    public string TtsVoiceEn { get; set; } = "Microsoft Zira";

    /// <summary>按语种保存的首选朗读音色（key 如 zh / en / ja / ko / fr / de / es / ru / pt / it / ar / th / vi）。</summary>
    public Dictionary<string, string> TtsVoicesByLang { get; set; } = new(StringComparer.OrdinalIgnoreCase);

    public string GetTtsVoice(string? langCode)
    {
        var norm = NormalizeTtsLangKey(langCode);
        if (!string.IsNullOrEmpty(norm)
            && TtsVoicesByLang != null
            && TtsVoicesByLang.TryGetValue(norm, out var mapped)
            && !string.IsNullOrWhiteSpace(mapped))
            return mapped;

        return norm switch
        {
            "zh" => TtsVoiceZh,
            "en" => TtsVoiceEn,
            _ => "",
        };
    }

    public void SetTtsVoice(string? langCode, string? voiceName)
    {
        var norm = NormalizeTtsLangKey(langCode);
        if (string.IsNullOrEmpty(norm)) return;

        TtsVoicesByLang ??= new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        var clean = voiceName?.Trim() ?? "";
        if (string.IsNullOrEmpty(clean))
            TtsVoicesByLang.Remove(norm);
        else
            TtsVoicesByLang[norm] = clean;

        if (norm == "zh") TtsVoiceZh = clean;
        else if (norm == "en") TtsVoiceEn = clean;
    }

    public void SyncTtsVoices()
    {
        if (TtsVoicesByLang == null)
            TtsVoicesByLang = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        else if (TtsVoicesByLang.Comparer != StringComparer.OrdinalIgnoreCase)
            TtsVoicesByLang = new Dictionary<string, string>(TtsVoicesByLang, StringComparer.OrdinalIgnoreCase);

        if (!TtsVoicesByLang.ContainsKey("zh") && !string.IsNullOrWhiteSpace(TtsVoiceZh))
            TtsVoicesByLang["zh"] = TtsVoiceZh;
        if (!TtsVoicesByLang.ContainsKey("en") && !string.IsNullOrWhiteSpace(TtsVoiceEn))
            TtsVoicesByLang["en"] = TtsVoiceEn;

        if (TtsVoicesByLang.TryGetValue("zh", out var zh) && !string.IsNullOrWhiteSpace(zh))
            TtsVoiceZh = zh;
        if (TtsVoicesByLang.TryGetValue("en", out var en) && !string.IsNullOrWhiteSpace(en))
            TtsVoiceEn = en;
    }

    private static string NormalizeTtsLangKey(string? code)
    {
        if (string.IsNullOrWhiteSpace(code)) return "";
        var dash = code.IndexOfAny(new[] { '-', '_' });
        return (dash > 0 ? code[..dash] : code).Trim().ToLowerInvariant();
    }

    /// <summary>语速百分比，-50 到 100，0 为常速。</summary>
    public int TtsRatePercent { get; set; }

    /// <summary>使用哪套引擎目录：gpu 对应 engine，cpu 对应 engine-cpu。</summary>
    public string EngineVariant { get; set; } = "gpu";

    /// <summary>浮窗不透明度，1.0 为完全不透明。</summary>
    public double PopupOpacity { get; set; } = 1.0;

    /// <summary>取词方式：auto / uia / clipboard。</summary>
    public string GrabMode { get; set; } = "auto";

    /// <summary>启动时预加载上次用的模型。默认关闭以降低待机内存占用，首次翻译时按需加载。</summary>
    public bool PrewarmModel { get; set; } = false;

    /// <summary>
    /// 极低待机内存模式：划词浮窗与截图 OCR 在独立子进程运行，关闭浮窗后立即释放
    /// WPF 渲染缓存与系统组件内存，主程序待机回落到约 17–20MB（弹出约 0.4 秒）。
    /// 关闭后改为同进程浮窗（约 0.03 秒瞬弹，翻译后主程序常驻约 42MB）。
    /// </summary>
    public bool PopupIsolateProcess { get; set; } = true;

    [JsonIgnore]
    public static string ConfigPath => Path.Combine(AppContext.BaseDirectory, "config.json");

    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    public static AppConfig Load()
    {
        for (var attempt = 0; attempt < 5; attempt++)
        {
            try
            {
                if (!File.Exists(ConfigPath))
                {
                    var created = new AppConfig();
                    created.Save();
                    return created;
                }

                var cfg = JsonSerializer.Deserialize<AppConfig>(File.ReadAllText(ConfigPath), JsonOpts);
                if (cfg == null) break;   // 空文件，按损坏处理
                Normalize(cfg);
                return cfg;
            }
            catch (IOException)
            {
                // 另一个进程正在写配置：等它写完再读。
                // 不能把“读不到”当成“配置损坏”，否则下一步写默认值就把用户设置覆盖了。
                if (attempt == 4) return new AppConfig();
                Thread.Sleep(30);
            }
            catch
            {
                break;
            }
        }

        BackupCorruptConfig();
        return new AppConfig();
    }

    private static void Normalize(AppConfig cfg)
    {
        if (cfg.QuickLanguages == null || cfg.QuickLanguages.Count == 0)
            cfg.QuickLanguages = new List<string> { "简体中文", "英语", "日语", "韩语" };
        cfg.DndBlacklistProcesses ??= new List<string>();
        cfg.CustomModelPaths ??= new List<string>();
        cfg.CustomVisionModels ??= new List<VisionModelEntry>();
        cfg.CustomOcrModelDirs ??= new List<string>();
        cfg.HiddenTextModels ??= new List<string>();
        cfg.HiddenVisionModels ??= new List<string>();
        cfg.HiddenOcrModels ??= new List<string>();
        cfg.LocalWorkMode = string.Equals(cfg.LocalWorkMode, "vision", StringComparison.OrdinalIgnoreCase)
            ? "vision" : "text_ocr";
        cfg.DownloadSource = string.Equals(cfg.DownloadSource, "global", StringComparison.OrdinalIgnoreCase) ? "global" : "cn";
        static string NormCompSort(string? s) => s?.ToLowerInvariant() switch
        {
            "size_asc" => "size_asc",
            "size_desc" => "size_desc",
            "name_asc" => "name_asc",
            _ => "recommended",
        };
        cfg.CompSortText = NormCompSort(cfg.CompSortText);
        cfg.CompSortOcr = NormCompSort(cfg.CompSortOcr);
        cfg.CompSortVision = NormCompSort(cfg.CompSortVision);
        cfg.OcrEngineMode = cfg.OcrEngineMode?.ToLowerInvariant() switch
        {
            "smart" => "smart",
            "offline" => "offline",
            _ => "system",
        };
        cfg.OcrIdleUnloadSeconds = cfg.OcrIdleUnloadSeconds < 0 ? -1 : Math.Clamp(cfg.OcrIdleUnloadSeconds, 0, 600);
        if (string.Equals(cfg.UnloadPolicy, "afterMinutes", StringComparison.OrdinalIgnoreCase))
            cfg.UnloadMinutes = Math.Clamp(cfg.UnloadMinutes <= 0 ? 5.0 : cfg.UnloadMinutes, 0.5, 10.0);
        if (string.Equals(cfg.VisionUnloadPolicy, "afterMinutes", StringComparison.OrdinalIgnoreCase))
            cfg.VisionUnloadMinutes = Math.Clamp(cfg.VisionUnloadMinutes <= 0 ? 5.0 : cfg.VisionUnloadMinutes, 0.5, 10.0);
        cfg.OcrCopyHotkey ??= "Alt+C";
        static double NormToastSeconds(double sec) => sec <= 1.25 ? 1.0 : sec <= 2.25 ? 1.5 : 3.0;
        cfg.OcrCopyToastSeconds = NormToastSeconds(cfg.OcrCopyToastSeconds);
        cfg.ModelUnloadToastSeconds = NormToastSeconds(cfg.ModelUnloadToastSeconds);
        cfg.UiLanguage = cfg.UiLanguage?.ToLowerInvariant() switch
        {
            "zh-cn" or "zh_cn" or "zh-hans" or "chinesesimplified" => "zh-CN",
            "zh-tw" or "zh_tw" or "zh-hk" or "zh-mo" or "zh-hant" or "chinesetraditional" => "zh-TW",
            "en" or "en-us" or "en-gb" or "english" => "en",
            "ja" or "ja-jp" or "japanese" => "ja",
            "ko" or "ko-kr" or "korean" => "ko",
            _ => "auto",
        };
        static string NormSort(string? s) => s?.ToLowerInvariant() switch
        {
            "size_asc" => "size_asc",
            "name_asc" => "name_asc",
            "name_desc" => "name_desc",
            _ => "size_desc",
        };
        cfg.ModelSortOrder = NormSort(cfg.ModelSortOrder);
        cfg.VisionModelSortOrder = NormSort(cfg.VisionModelSortOrder);
        cfg.OcrModelSortOrder = NormSort(cfg.OcrModelSortOrder);
        cfg.ApiProfiles ??= new List<ApiProfile>();
        // 历史版本遗留的默认 PopupWidth=440 并未启用，迁移为 580
        cfg.PopupWidth = cfg.PopupWidth < 460 ? 580 : Math.Clamp(cfg.PopupWidth, 460, 840);
        cfg.PopupSourceMaxHeight = cfg.PopupSourceMaxHeight <= 0 ? 96 : Math.Clamp(cfg.PopupSourceMaxHeight, 60, 420);
        cfg.PopupResultMaxHeight = cfg.PopupResultMaxHeight <= 0 ? 400 : Math.Clamp(cfg.PopupResultMaxHeight, 220, 680);
        cfg.UiFontScale = cfg.UiFontScale <= 0 ? 1.0 : Math.Clamp(cfg.UiFontScale, 0.85, 1.35);
        if (!cfg.AutoDirection && (string.IsNullOrWhiteSpace(cfg.SecondaryTargetLanguage) || cfg.SecondaryTargetLanguage == "英语"))
            cfg.SecondaryTargetLanguage = "";
        cfg.SecondaryTargetLanguage = (cfg.SecondaryTargetLanguage ?? "").Trim();
        if (string.Equals(cfg.SecondaryTargetLanguage, cfg.TargetLanguage, StringComparison.Ordinal))
            cfg.SecondaryTargetLanguage = "";
        cfg.AutoDirection = !string.IsNullOrWhiteSpace(cfg.SecondaryTargetLanguage);
        cfg.SyncTtsVoices();
        cfg.SyncActiveProfileToTopLevel();
    }

    /// <summary>
    /// 配置读不出来时先留一份现场再返回默认值：方便排查，也避免后续保存把原文件彻底覆盖掉。
    /// </summary>
    private static void BackupCorruptConfig()
    {
        try
        {
            if (File.Exists(ConfigPath))
                File.Copy(ConfigPath, ConfigPath + ".bad", overwrite: true);
        }
        catch { }
    }

    /// <summary>
    /// 保证顶层 ApiType / ApiBaseUrl / ApiKey / ApiModel 始终与当前 ActiveProfile 保持一致，
    /// 避免切换或保存配置后出现“界面显示百度翻译、底层仍用旧 OpenAI 地址”的错位。
    /// </summary>
    public void SyncActiveProfileToTopLevel()
    {
        if (string.IsNullOrWhiteSpace(ActiveProfile) || ApiProfiles == null || ApiProfiles.Count == 0)
            return;

        var active = ApiProfiles.FirstOrDefault(p =>
            string.Equals(p.Name, ActiveProfile, StringComparison.Ordinal));
        if (active == null) return;

        ApiType = string.IsNullOrWhiteSpace(active.Type) ? "openai" : active.Type;
        ApiBaseUrl = active.BaseUrl ?? "";
        ApiKey = active.ApiKey ?? "";
        ApiModel = active.Model ?? "";
    }

    public void Save()
    {
        SyncTtsVoices();
        SyncActiveProfileToTopLevel();
        var json = JsonSerializer.Serialize(this, JsonOpts);

        // 先写临时文件再整体替换：写到一半崩溃/断电不会留下半个 JSON，
        // 其它进程也不会读到只写了一半的配置。
        var tmp = ConfigPath + ".tmp";
        for (var attempt = 0; attempt < 5; attempt++)
        {
            try
            {
                File.WriteAllText(tmp, json);
                File.Move(tmp, ConfigPath, overwrite: true);
                return;
            }
            catch (IOException)
            {
                // 目标文件正好被另一个进程读着：稍等重试
                Thread.Sleep(30);
            }
            catch
            {
                break;   // 目录只读等情况，静默失败
            }
        }

        try { if (File.Exists(tmp)) File.Delete(tmp); } catch { }
    }

    /// <summary>
    /// 只改一个/几个字段的“读-改-写”：先读磁盘上的最新配置，再覆盖指定字段。
    /// 子进程（浮窗、设置页）内存里的配置可能是几分钟前加载的，直接整份 Save
    /// 会把别处刚保存的设置盖掉，所以单字段修改统一走这里。
    /// </summary>
    public static void Update(Action<AppConfig> mutate)
    {
        for (var attempt = 0; attempt < 3; attempt++)
        {
            try
            {
                AppConfig latest;
                if (File.Exists(ConfigPath))
                {
                    var cfg = JsonSerializer.Deserialize<AppConfig>(File.ReadAllText(ConfigPath), JsonOpts);
                    if (cfg == null) return;   // 文件损坏：宁可不写，也不要用默认值覆盖
                    Normalize(cfg);
                    latest = cfg;
                }
                else
                {
                    latest = new AppConfig();
                }

                mutate(latest);
                latest.Save();
                return;
            }
            catch (IOException)
            {
                Thread.Sleep(30);
            }
            catch
            {
                return;
            }
        }
    }

    /// <summary>深拷贝一份配置，用于"点取消时恢复到改动前"。</summary>
    public AppConfig Clone()
    {
        var json = JsonSerializer.Serialize(this, JsonOpts);
        var copy = JsonSerializer.Deserialize<AppConfig>(json, JsonOpts) ?? new AppConfig();
        copy.SyncTtsVoices();
        return copy;
    }

    /// <summary>把另一份配置的字段值全部覆盖到当前实例上（保持引用不变）。</summary>
    public void CopyFrom(AppConfig source)
    {
        foreach (var prop in typeof(AppConfig).GetProperties(
                     System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Instance))
        {
            if (!prop.CanWrite) continue;
            try
            {
                var value = prop.GetValue(source);
                // 列表要复制一份：直接把快照里的 List 引用挂过来，
                // 之后删接口/改语言会连快照一起改掉，点「取消」就恢复不回去了。
                value = value switch
                {
                    List<string> list => new List<string>(list),
                    Dictionary<string, string> dict => new Dictionary<string, string>(dict, StringComparer.OrdinalIgnoreCase),
                    List<ApiProfile> profiles => profiles.Select(p => p.Clone()).ToList(),
                    List<VisionModelEntry> visions => visions.Select(v => v.Clone()).ToList(),
                    _ => value,
                };
                prop.SetValue(this, value);
            }
            catch { /* 个别只读计算属性跳过 */ }
        }
    }
}

/// <summary>一套在线接口配置。ApiKey 对百度是「appid:密钥」，对有道是「appKey:appSecret」。</summary>
public sealed class ApiProfile
{
    public string Name { get; set; } = "新接口";
    public string Type { get; set; } = "openai";
    public string BaseUrl { get; set; } = "";
    public string ApiKey { get; set; } = "";
    public string Model { get; set; } = "";

    public ApiProfile Clone() => new()
    {
        Name = Name,
        Type = Type,
        BaseUrl = BaseUrl,
        ApiKey = ApiKey,
        Model = Model,
    };
}

/// <summary>一套视觉大模型配对（主模型 .gguf + 多模态投影 mmproj*.gguf），可做纯文本翻译与截图直接识别翻译。</summary>
public sealed class VisionModelEntry
{
    public string ModelPath { get; set; } = "";
    public string MmprojPath { get; set; } = "";
    public string DisplayName { get; set; } = "";

    public VisionModelEntry Clone() => new()
    {
        ModelPath = ModelPath,
        MmprojPath = MmprojPath,
        DisplayName = DisplayName,
    };
}
