using System.Globalization;
using System.Reflection;
using System.Security;
using System.Text;
using System.Text.RegularExpressions;
using QuickTrans.Models;
using Windows.Media.Core;
using Windows.Media.Playback;
using Windows.Media.SpeechSynthesis;

namespace QuickTrans.Services;

/// <summary>
/// 语音朗读服务（方案 A 增强版）：
/// 1. 同时枚举 WinRT OneCore 语音与经典 SAPI5 注册表/适配器语音（支持 NaturalVoiceSAPIAdapter 等自然音色桥接）；
/// 2. 自动识别 zh / en / ja / ko 语种匹配对应发音人；
/// 3. 对中英混排文本自动生成多 &lt;voice&gt; 分段 SSML，避免单一语种音色吞音或生硬读英文。
/// </summary>
public sealed class SpeechService : IDisposable
{
    public const string SapiPrefix = "[SAPI5] ";

    private SpeechSynthesizer? _synth;
    private MediaPlayer? _player;
    private MediaSource? _source;
    private SpeechSynthesisStream? _stream;
    private readonly object _gate = new();

    private int _version;
    private volatile bool _synthesizing;
    private volatile bool _sapiSpeaking;
    private object? _activeSapiVoice;

    public event Action? Stopped;
    public event Action<string>? SpeakFailed;

    public bool IsSpeaking =>
        _synthesizing
        || _sapiSpeaking
        || _player?.PlaybackSession.PlaybackState == MediaPlaybackState.Playing;

    public static string LanguageNameToTtsCode(string? langName) => langName switch
    {
        "简体中文" or "繁体中文" or "繁體中文" => "zh",
        "英语" or "英文" => "en",
        "日语" or "日文" => "ja",
        "韩语" or "韩文" => "ko",
        "法语" => "fr",
        "德语" => "de",
        "西班牙语" => "es",
        "俄语" => "ru",
        "葡萄牙语" => "pt",
        "意大利语" => "it",
        "阿拉伯语" => "ar",
        "泰语" => "th",
        "越南语" => "vi",
        _ => "",
    };

    public static string SampleTextForLanguage(string langCode) => langCode.ToLowerInvariant() switch
    {
        "zh" => "你好，这是语音朗读试听。",
        "ja" => "こんにちは、音声読み上げのテストです。",
        "ko" => "안녕하세요, 음성 읽기 테스트입니다.",
        "fr" => "Bonjour, ceci est un test de lecture vocale.",
        "de" => "Hallo, dies ist ein Sprachtest.",
        "es" => "Hola, esta es una prueba de lectura en voz alta.",
        "ru" => "Привет, это проверка голосового чтения.",
        "pt" => "Olá, este é um teste de leitura em voz alta.",
        "it" => "Ciao, questo è un test di lettura vocale.",
        "ar" => "مرحبا، هذا اختبار للقراءة الصوتية.",
        "th" => "สวัสดี นี่คือการทดสอบการอ่านออกเสียง",
        "vi" => "Xin chào, đây là bài kiểm tra đọc giọng nói.",
        _ => "Hello, this is a voice playback test.",
    };

    /// <summary>识别朗读文本的主语种（"ja" / "ko" / "ru" / "ar" / "th" / "vi" / "zh" / "en"）。</summary>
    public static string DetectSpeechLanguage(string? text)
    {
        if (string.IsNullOrWhiteSpace(text)) return "en";

        foreach (var ch in text)
        {
            if ((ch >= '\u3040' && ch <= '\u309F') || (ch >= '\u30A0' && ch <= '\u30FF'))
                return "ja";
            if ((ch >= '\uAC00' && ch <= '\uD7AF') || (ch >= '\u1100' && ch <= '\u11FF'))
                return "ko";
        }

        if (TranslationService.IsMostlyCyrillic(text)) return "ru";
        if (TranslationService.IsMostlyArabic(text)) return "ar";
        if (TranslationService.IsMostlyThai(text)) return "th";
        if (TranslationService.IsMostlyVietnamese(text)) return "vi";
        return TranslationService.IsMostlyChinese(text) ? "zh" : "en";
    }

    /// <summary>
    /// 结合当前译文目标语种与文本特征判断朗读语种：
    /// 法/德/西/葡/意等拉丁字母语种仅靠字符集容易混作 "en"，当目标语种已知时优先采用目标语种的音色。
    /// </summary>
    public static string ResolveSpeechLangForText(string? text, string? targetLangName)
    {
        var detected = DetectSpeechLanguage(text);
        if (detected == "en")
        {
            var hintCode = LanguageNameToTtsCode(targetLangName);
            if (hintCode is "fr" or "de" or "es" or "pt" or "it" or "vi")
                return hintCode;
        }
        return detected;
    }

    private static readonly Regex MixedRunRegex = new(
        @"([\u4E00-\u9FFF\u3400-\u4DBF\u3040-\u30FF\uAC00-\uD7AF，。、！？：；（）《》“”‘’]+|[A-Za-z0-9][A-Za-z0-9_\-.'/:+#]*)",
        RegexOptions.Compiled);

    /// <summary>
    /// 为中英混排或单语文本生成 SSML：当文本同时包含中文与英文单词且中/英文音色不同时，
    /// 按词段自动切换 &lt;voice&gt;，兼顾中文自然度与英文单词读音准确度。
    /// </summary>
    public static string BuildMixedLanguageSsml(
        string text,
        string primaryLang,
        string zhVoiceName,
        string enVoiceName,
        double rate,
        string? primaryVoiceName = null)
    {
        var ratePct = (int)Math.Round((Math.Clamp(rate, 0.5, 3.0) - 1.0) * 100.0);
        var rateAttr = ratePct >= 0 ? $"+{ratePct}%" : $"{ratePct}%";
        var xmlLang = primaryLang switch
        {
            "zh" => "zh-CN",
            "ja" => "ja-JP",
            "ko" => "ko-KR",
            _ => "en-US",
        };

        var mainVoice = !string.IsNullOrWhiteSpace(primaryVoiceName)
            ? primaryVoiceName
            : (string.Equals(primaryLang, "zh", StringComparison.OrdinalIgnoreCase) ? zhVoiceName : enVoiceName);

        var hasZh = !string.IsNullOrWhiteSpace(zhVoiceName);
        var hasEn = !string.IsNullOrWhiteSpace(enVoiceName);
        var canMix = string.Equals(primaryLang, "zh", StringComparison.OrdinalIgnoreCase)
                     && hasZh
                     && hasEn
                     && !string.Equals(zhVoiceName, enVoiceName, StringComparison.OrdinalIgnoreCase)
                     && ContainsCjk(text)
                     && ContainsAsciiWord(text);

        var sb = new StringBuilder();
        sb.Append($"<speak version=\"1.0\" xmlns=\"http://www.w3.org/2001/10/synthesis\" xml:lang=\"{xmlLang}\">");

        if (!canMix)
        {
            var escaped = SecurityElement.Escape(text) ?? "";
            if (!string.IsNullOrWhiteSpace(mainVoice))
                sb.Append($"<voice name=\"{SecurityElement.Escape(mainVoice)}\"><prosody rate=\"{rateAttr}\">{escaped}</prosody></voice>");
            else
                sb.Append($"<prosody rate=\"{rateAttr}\">{escaped}</prosody>");
            sb.Append("</speak>");
            return sb.ToString();
        }

        var pos = 0;
        foreach (Match m in MixedRunRegex.Matches(text))
        {
            if (m.Index > pos)
            {
                var gap = text[pos..m.Index];
                AppendVoiceRun(sb, mainVoice, rateAttr, gap);
            }
            var token = m.Value;
            var isLatin = IsAsciiToken(token);
            var voice = isLatin ? enVoiceName : zhVoiceName;
            AppendVoiceRun(sb, voice, rateAttr, token);
            pos = m.Index + m.Length;
        }
        if (pos < text.Length)
            AppendVoiceRun(sb, mainVoice, rateAttr, text[pos..]);

        sb.Append("</speak>");
        return sb.ToString();
    }

    private static void AppendVoiceRun(StringBuilder sb, string voiceName, string rateAttr, string segment)
    {
        if (string.IsNullOrEmpty(segment)) return;
        var escaped = SecurityElement.Escape(segment) ?? "";
        if (string.IsNullOrWhiteSpace(escaped)) return;
        if (!string.IsNullOrWhiteSpace(voiceName))
            sb.Append($"<voice name=\"{SecurityElement.Escape(voiceName)}\"><prosody rate=\"{rateAttr}\">{escaped}</prosody></voice>");
        else
            sb.Append($"<prosody rate=\"{rateAttr}\">{escaped}</prosody>");
    }

    private static bool ContainsCjk(string s) =>
        s.Any(c => c >= '\u4E00' && c <= '\u9FFF');

    private static bool ContainsAsciiWord(string s)
    {
        var run = 0;
        foreach (var c in s)
        {
            if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'))
            {
                if (++run >= 2) return true;
            }
            else
            {
                run = 0;
            }
        }
        return false;
    }

    private static bool IsAsciiToken(string token) =>
        token.Any(c => (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9'));

    private void EnsurePlayer()
    {
        if (_player != null) return;
        _player = new MediaPlayer { AudioCategory = MediaPlayerAudioCategory.Speech };
        _player.MediaEnded += (_, _) =>
        {
            var v = _version;
            Task.Run(() =>
            {
                if (v != _version) return;
                ReleaseMedia();
                Stopped?.Invoke();
            });
        };
        _player.MediaFailed += (_, _) =>
        {
            Task.Run(() =>
            {
                ReleaseMedia();
                Stopped?.Invoke();
            });
        };
    }

    /// <summary>朗读文本（自动识别语种、支持 WinRT OneCore + SAPI5 与混排 SSML）。</summary>
    public async Task SpeakAsync(string text, string lang, AppConfig cfg, CancellationToken ct = default)
    {
        var version = StopCore();

        if (string.IsNullOrWhiteSpace(text))
        {
            Stopped?.Invoke();
            return;
        }

        var detectedLang = string.IsNullOrWhiteSpace(lang) ? DetectSpeechLanguage(text) : lang.ToLowerInvariant();
        var configured = cfg.GetTtsVoice(detectedLang);

        var rate = Math.Clamp(1.0 + cfg.TtsRatePercent / 100.0, 0.5, 3.0);

        // 若配置了 SAPI5 / 外部桥接语音（如 NaturalVoiceSAPIAdapter 挂载的自然音色）则直接走 SAPI5 COM
        if (!string.IsNullOrWhiteSpace(configured)
            && configured.StartsWith(SapiPrefix, StringComparison.Ordinal))
        {
            var sapiName = configured[SapiPrefix.Length..];
            await SpeakViaSapi5Async(text, sapiName, cfg.TtsRatePercent, version, ct);
            return;
        }

        var winRtVoices = SpeechSynthesizer.AllVoices.ToList();
        var voice = (!string.IsNullOrWhiteSpace(configured)
                        ? winRtVoices.FirstOrDefault(v => string.Equals(v.DisplayName, configured, StringComparison.OrdinalIgnoreCase))
                        : null)
                    ?? winRtVoices
                        .FirstOrDefault(v => v.Language.StartsWith(detectedLang, StringComparison.OrdinalIgnoreCase));

        if (voice == null)
        {
            // 若 WinRT 没有对应语种语音包，尝试 SAPI5 里的同语种语音
            var sapiMatch = EnumerateSapi5Voices()
                .FirstOrDefault(s => s.Language.StartsWith(detectedLang, StringComparison.OrdinalIgnoreCase));
            if (sapiMatch.Name != null)
            {
                var rawSapi = sapiMatch.Name.StartsWith(SapiPrefix, StringComparison.Ordinal)
                    ? sapiMatch.Name[SapiPrefix.Length..]
                    : sapiMatch.Name;
                await SpeakViaSapi5Async(text, rawSapi, cfg.TtsRatePercent, version, ct);
                return;
            }

            voice = SpeechSynthesizer.DefaultVoice;
            if (voice == null)
                throw new InvalidOperationException("系统里没有可用的语音包，请在 Windows 设置的「语音」里添加");
        }

        _synth ??= new SpeechSynthesizer();
        _synth.Voice = voice;
        _synth.Options.SpeakingRate = rate;

        var zhCfg = cfg.GetTtsVoice("zh");
        var enCfg = cfg.GetTtsVoice("en");
        var zhWinRt = (!string.IsNullOrWhiteSpace(zhCfg)
                          ? winRtVoices.FirstOrDefault(v => string.Equals(v.DisplayName, zhCfg, StringComparison.OrdinalIgnoreCase))?.DisplayName
                          : null)
                      ?? winRtVoices.FirstOrDefault(v => v.Language.StartsWith("zh", StringComparison.OrdinalIgnoreCase))?.DisplayName
                      ?? "";
        var enWinRt = (!string.IsNullOrWhiteSpace(enCfg)
                          ? winRtVoices.FirstOrDefault(v => string.Equals(v.DisplayName, enCfg, StringComparison.OrdinalIgnoreCase))?.DisplayName
                          : null)
                      ?? winRtVoices.FirstOrDefault(v => v.Language.StartsWith("en", StringComparison.OrdinalIgnoreCase))?.DisplayName
                      ?? "";

        SpeechSynthesisStream stream;
        _synthesizing = true;
        try
        {
            using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeoutCts.CancelAfter(8000);
            var ssml = BuildMixedLanguageSsml(text, detectedLang, zhWinRt, enWinRt, rate, voice.DisplayName);
            try
            {
                stream = await _synth.SynthesizeSsmlToStreamAsync(ssml).AsTask(timeoutCts.Token);
            }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested)
            {
                if (version == _version)
                {
                    SpeakFailed?.Invoke(I18n.T("Str_TtsOnlineTimeout"));
                    Stopped?.Invoke();
                }
                return;
            }
            catch
            {
                try
                {
                    stream = await _synth.SynthesizeTextToStreamAsync(text).AsTask(timeoutCts.Token);
                }
                catch (OperationCanceledException) when (!ct.IsCancellationRequested)
                {
                    if (version == _version)
                    {
                        SpeakFailed?.Invoke(I18n.T("Str_TtsOnlineTimeout"));
                        Stopped?.Invoke();
                    }
                    return;
                }
            }
        }
        finally
        {
            _synthesizing = false;
        }

        EnsurePlayer();
        lock (_gate)
        {
            if (version != _version)
            {
                try { stream.Dispose(); } catch { }
                return;
            }
            _stream = stream;
            _source = MediaSource.CreateFromStream(stream, stream.ContentType);
            _player!.Source = _source;
        }
        if (version == _version)
            _player!.Play();
    }

    private Task SpeakViaSapi5Async(string text, string voiceDescription, int ratePercent, int version, CancellationToken ct)
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var th = new Thread(() =>
        {
            object? spVoice = null;
            try
            {
                var sapiType = Type.GetTypeFromProgID("SAPI.SpVoice");
                if (sapiType == null)
                    throw new InvalidOperationException("系统未注册 SAPI.SpVoice");

                spVoice = Activator.CreateInstance(sapiType)!;
                _activeSapiVoice = spVoice;
                _sapiSpeaking = true;

                // SAPI5 Rate range: -10 .. +10
                var sapiRate = Math.Clamp((int)Math.Round(ratePercent / 10.0), -10, 10);
                sapiType.InvokeMember("Rate", BindingFlags.SetProperty, null, spVoice, new object[] { sapiRate });

                var tokens = sapiType.InvokeMember("GetVoices", BindingFlags.InvokeMethod, null, spVoice, new object[] { "", "" });
                if (tokens != null)
                {
                    var tokensType = tokens.GetType();
                    var count = Convert.ToInt32(tokensType.InvokeMember("Count", BindingFlags.GetProperty, null, tokens, null));
                    for (var i = 0; i < count; i++)
                    {
                        var tok = tokensType.InvokeMember("Item", BindingFlags.InvokeMethod, null, tokens, new object[] { i });
                        if (tok == null) continue;
                        var desc = tok.GetType().InvokeMember("GetDescription", BindingFlags.InvokeMethod, null, tok, null)?.ToString() ?? "";
                        if (string.Equals(desc, voiceDescription, StringComparison.OrdinalIgnoreCase))
                        {
                            sapiType.InvokeMember("Voice", BindingFlags.SetProperty, null, spVoice, new[] { tok });
                            break;
                        }
                    }
                }

                if (version != _version || ct.IsCancellationRequested)
                {
                    tcs.TrySetResult();
                    return;
                }

                // SVSFlagsAsync (1) | SVSFPurgeBeforeSpeak (2) = 3
                sapiType.InvokeMember("Speak", BindingFlags.InvokeMethod, null, spVoice, new object[] { text, 3 });
                tcs.TrySetResult();

                var startedMs = Environment.TickCount64;
                var hasProgressed = false;
                string? failedMsg = null;

                while (version == _version && !ct.IsCancellationRequested)
                {
                    var done = Convert.ToBoolean(sapiType.InvokeMember("WaitUntilDone", BindingFlags.InvokeMethod, null, spVoice, new object[] { 120 }));
                    var (lastHResult, wordPos, wordLen) = ReadSapiStatus(sapiType, spVoice);
                    if (wordPos > 0 || wordLen > 0)
                        hasProgressed = true;

                    if (lastHResult < 0)
                    {
                        failedMsg = I18n.T("Str_TtsOnlineTimeout");
                        try { sapiType.InvokeMember("Speak", BindingFlags.InvokeMethod, null, spVoice, new object[] { "", 3 }); } catch { }
                        break;
                    }

                    if (done) break;

                    if (!hasProgressed && (Environment.TickCount64 - startedMs) >= 8000)
                    {
                        failedMsg = I18n.T("Str_TtsOnlineTimeout");
                        try { sapiType.InvokeMember("Speak", BindingFlags.InvokeMethod, null, spVoice, new object[] { "", 3 }); } catch { }
                        break;
                    }
                }

                if (version != _version || ct.IsCancellationRequested)
                {
                    try { sapiType.InvokeMember("Speak", BindingFlags.InvokeMethod, null, spVoice, new object[] { "", 3 }); } catch { }
                }
                else if (!string.IsNullOrEmpty(failedMsg))
                {
                    SpeakFailed?.Invoke(failedMsg);
                }
            }
            catch (Exception ex)
            {
                tcs.TrySetException(ex);
            }
            finally
            {
                if (ReferenceEquals(_activeSapiVoice, spVoice))
                {
                    _sapiSpeaking = false;
                    _activeSapiVoice = null;
                }
                if (version == _version)
                    Stopped?.Invoke();
            }
        })
        {
            IsBackground = true,
        };
        th.SetApartmentState(ApartmentState.STA);
        th.Start();
        return tcs.Task;
    }

    private static (int LastHResult, int InputWordPos, int InputWordLen) ReadSapiStatus(Type sapiType, object spVoice)
    {
        try
        {
            var status = sapiType.InvokeMember("Status", BindingFlags.GetProperty, null, spVoice, null);
            if (status == null) return (0, 0, 0);
            var st = status.GetType();
            var hr = Convert.ToInt32(st.InvokeMember("LastHResult", BindingFlags.GetProperty, null, status, null));
            var pos = Convert.ToInt32(st.InvokeMember("InputWordPosition", BindingFlags.GetProperty, null, status, null));
            var len = Convert.ToInt32(st.InvokeMember("InputWordLength", BindingFlags.GetProperty, null, status, null));
            return (hr, pos, len);
        }
        catch
        {
            return (0, 0, 0);
        }
    }

    public void Stop()
    {
        StopCore();
        Stopped?.Invoke();
    }

    private int StopCore()
    {
        var v = Interlocked.Increment(ref _version);
        try
        {
            _player?.Pause();
            ReleaseMedia();
        }
        catch { }

        var sp = _activeSapiVoice;
        if (sp != null)
        {
            try
            {
                sp.GetType().InvokeMember("Speak", BindingFlags.InvokeMethod, null, sp, new object[] { "", 3 });
            }
            catch { }
        }
        _sapiSpeaking = false;
        return v;
    }

    private void ReleaseMedia()
    {
        lock (_gate)
        {
            try { if (_player != null) _player.Source = null; } catch { }
            try { _source?.Dispose(); } catch { }
            try { _stream?.Dispose(); } catch { }
            _source = null;
            _stream = null;
        }
    }

    private static List<(string Name, string Language)> EnumerateSapi5Voices()
    {
        var list = new List<(string Name, string Language)>();
        try
        {
            var sapiType = Type.GetTypeFromProgID("SAPI.SpVoice");
            if (sapiType == null) return list;
            var sp = Activator.CreateInstance(sapiType);
            if (sp == null) return list;
            var tokens = sapiType.InvokeMember("GetVoices", BindingFlags.InvokeMethod, null, sp, new object[] { "", "" });
            if (tokens == null) return list;
            var tType = tokens.GetType();
            var count = Convert.ToInt32(tType.InvokeMember("Count", BindingFlags.GetProperty, null, tokens, null));
            for (var i = 0; i < count; i++)
            {
                var tok = tType.InvokeMember("Item", BindingFlags.InvokeMethod, null, tokens, new object[] { i });
                if (tok == null) continue;
                var tokType = tok.GetType();
                var desc = tokType.InvokeMember("GetDescription", BindingFlags.InvokeMethod, null, tok, null)?.ToString();
                if (string.IsNullOrWhiteSpace(desc)) continue;

                var langHex = "";
                try
                {
                    langHex = tokType.InvokeMember("GetAttribute", BindingFlags.InvokeMethod, null, tok, new object[] { "Language" })?.ToString() ?? "";
                }
                catch { }
                var langCode = ResolveLcidLanguage(langHex);
                list.Add((SapiPrefix + desc, langCode));
            }
        }
        catch { }
        return list;
    }

    private static string ResolveLcidLanguage(string? hexLcid)
    {
        if (string.IsNullOrWhiteSpace(hexLcid)) return "en-US";
        var clean = hexLcid.Split(';', StringSplitOptions.RemoveEmptyEntries).FirstOrDefault()?.Trim() ?? "";
        if (int.TryParse(clean, NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var lcid) && lcid > 0)
        {
            try
            {
                var ci = CultureInfo.GetCultureInfo(lcid);
                if (!string.IsNullOrWhiteSpace(ci.Name)) return ci.Name;
            }
            catch { }
        }
        return "en-US";
    }

    /// <summary>系统里的全部语音（WinRT OneCore + 唯一 SAPI5 音色），供设置页按语言分组展示。</summary>
    public static IReadOnlyList<(string Name, string Language)> GetSystemVoices()
    {
        var winRt = SpeechSynthesizer.AllVoices
            .Select(v => (Name: v.DisplayName, Language: v.Language))
            .ToList();

        var existingShortNames = winRt
            .Select(v => v.Name.Replace("Microsoft ", "", StringComparison.OrdinalIgnoreCase).Split('-')[0].Trim())
            .ToHashSet(StringComparer.OrdinalIgnoreCase);

        foreach (var sapi in EnumerateSapi5Voices())
        {
            var raw = sapi.Name[SapiPrefix.Length..];
            var shortKey = raw.Replace("Microsoft ", "", StringComparison.OrdinalIgnoreCase)
                .Replace(" Desktop", "", StringComparison.OrdinalIgnoreCase)
                .Split('-')[0].Trim();
            if (!existingShortNames.Contains(shortKey))
                winRt.Add(sapi);
        }

        return winRt
            .OrderBy(v => v.Language)
            .ThenBy(v => v.Name)
            .ToList();
    }

    public void Dispose()
    {
        Interlocked.Increment(ref _version);
        ReleaseMedia();
        try { _player?.Dispose(); } catch { }
        try { _synth?.Dispose(); } catch { }
        _player = null;
        _synth = null;
    }
}
