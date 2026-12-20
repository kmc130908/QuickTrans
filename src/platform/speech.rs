use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
use windows::Win32::Media::Speech::{
    ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SPCAT_VOICES, SPF_ASYNC, SPF_IS_NOT_XML,
    SPF_PURGEBEFORESPEAK, SPRS_DONE, SPRS_IS_SPEAKING, SPVOICESTATUS, SpObjectTokenCategory,
    SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::core::logger;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(8);
const SAPI_PREFIX: &str = "[SAPI5] ";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceEntry {
    pub display_name: String,
    pub language: String,
}

static SPEAKING: AtomicBool = AtomicBool::new(false);
static SPEAK_GEN: AtomicU64 = AtomicU64::new(0);
static ACTIVE_PLAYER: OnceLock<Mutex<Option<MediaPlayer>>> = OnceLock::new();

fn player_slot() -> &'static Mutex<Option<MediaPlayer>> {
    ACTIVE_PLAYER.get_or_init(|| Mutex::new(None))
}

struct RoGuard {
    initialized: bool,
}

impl RoGuard {
    fn init_mta() -> Self {
        let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
        Self { initialized }
    }
}

impl Drop for RoGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { RoUninitialize() };
        }
    }
}

struct StaComGuard {
    initialized: bool,
}

impl StaComGuard {
    fn init() -> Self {
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        Self { initialized }
    }
}

impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn take_cotask_pwstr(pw: PWSTR) -> Option<String> {
    if pw.is_null() {
        return None;
    }
    let s = unsafe { pw.to_string().ok() };
    unsafe { CoTaskMemFree(Some(pw.0 as *const _)) };
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn read_sapi_token_info(tok: &ISpObjectToken) -> Option<VoiceEntry> {
    let mut name = unsafe { tok.GetStringValue(PCWSTR::null()).ok().and_then(take_cotask_pwstr) };
    let mut lang_hex = String::new();
    if let Ok(attr) = unsafe { tok.OpenKey(w!("Attributes")) } {
        if name.is_none() {
            name = unsafe { attr.GetStringValue(w!("Name")).ok().and_then(take_cotask_pwstr) };
        }
        if let Some(lh) = unsafe {
            attr.GetStringValue(w!("Language"))
                .ok()
                .and_then(take_cotask_pwstr)
        } {
            lang_hex = lh;
        }
    }
    let display_name = name?;
    let language = lcid_hex_to_bcp47(&lang_hex);
    Some(VoiceEntry {
        display_name,
        language,
    })
}

/// 通过 SAPI5 COM `ISpObjectTokenCategory::EnumTokens` 动态枚举全部 SAPI5 音色
/// （完整支持 NaturalVoiceSAPIAdapter 的动态自然语音枚举器，不再遗漏 Win11 离线自然语音）
fn list_sapi5_com_voices() -> Vec<VoiceEntry> {
    let enumerate = || -> Vec<VoiceEntry> {
        let _com = StaComGuard::init();
        let Ok(cat): windows::core::Result<ISpObjectTokenCategory> =
            (unsafe { CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL) })
        else {
            return Vec::new();
        };
        if unsafe { cat.SetId(SPCAT_VOICES, false) }.is_err() {
            return Vec::new();
        }
        let Ok(tokens) = (unsafe { cat.EnumTokens(PCWSTR::null(), PCWSTR::null()) }) else {
            return Vec::new();
        };
        let mut count = 0u32;
        if unsafe { tokens.GetCount(&mut count) }.is_err() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(tok) = unsafe { tokens.Item(i) }
                && let Some(entry) = read_sapi_token_info(&tok)
            {
                out.push(entry);
            }
        }
        out
    };

    // 始终在独立 STA 线程执行 SAPI5 COM 枚举，避免调用线程处于 MTA 时触发 RPC_E_CHANGED_MODE
    std::thread::Builder::new()
        .name("qt-sapi-enum".into())
        .spawn(enumerate)
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_default()
}

/// 合并 SAPI5 COM 动态枚举（主通道）与注册表静态枚举（兜底）
fn list_sapi5_voices() -> Vec<VoiceEntry> {
    let mut out = list_sapi5_com_voices();
    let mut seen: HashSet<String> = out
        .iter()
        .map(|v| v.display_name.to_ascii_lowercase())
        .collect();
    for v in list_sapi5_registry_voices() {
        let key = v.display_name.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(v);
        }
    }
    out
}

fn strip_sapi_prefix(name: &str) -> &str {
    let trimmed = name.trim();
    if let Some(prefix) = trimmed.get(..SAPI_PREFIX.len())
        && prefix.eq_ignore_ascii_case(SAPI_PREFIX)
        && let Some(rest) = trimmed.get(SAPI_PREFIX.len()..)
    {
        rest.trim()
    } else {
        trimmed
    }
}

fn sapi_speak_flags() -> u32 {
    (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32
}

/// 仅当代次仍等于 `my_gen` 时才写入播放器槽位；否则返回 `Err(value)` 由调用方立即释放。
/// 若槽位内存在旧值，一并经 `Ok(Some(prev))` 返回给调用方在锁外销毁，避免覆盖泄漏。
fn try_install_player_if_current<T>(
    slot: &Mutex<Option<T>>,
    generation: &AtomicU64,
    my_gen: u64,
    value: T,
) -> Result<Option<T>, T> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if generation.load(Ordering::Acquire) != my_gen {
        return Err(value);
    }
    Ok(guard.replace(value))
}

fn take_player_if_current<T>(
    slot: &Mutex<Option<T>>,
    generation: &AtomicU64,
    my_gen: u64,
) -> Option<T> {
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if generation.load(Ordering::Acquire) == my_gen {
        guard.take()
    } else {
        None
    }
}

/// 判断系统语音是否为自然/神经/在线自然语音（而非传统 SAPI5/OneCore 电子音）
pub fn is_natural_voice(display_name: &str) -> bool {
    let lo = display_name.to_ascii_lowercase();
    lo.contains("natural") || lo.contains("neural") || lo.contains("online")
}

/// 生成精简去噪后的语音音色展示名：去掉冗余 `[SAPI5]` / `Microsoft ` 前缀，
/// 保留核心音色名与 `Natural / Online / Desktop / Mobile` 及地区区分标识。
pub fn format_voice_short_label(raw_name: &str) -> String {
    let mut s = strip_sapi_prefix(raw_name).trim();
    if let Some(rest) = s
        .get(.."Microsoft ".len())
        .filter(|p| p.eq_ignore_ascii_case("Microsoft "))
        .and_then(|_| s.get("Microsoft ".len()..))
    {
        s = rest.trim();
    }
    if let Some((head, tail)) = s.split_once(" - ") {
        let head = head.trim();
        let tail = tail.trim();
        if let (Some(l), Some(r)) = (tail.find('('), tail.rfind(')'))
            && r > l + 1
        {
            let region = tail[l + 1..r].trim();
            if !region.is_empty() {
                return format!("{head} · {region}");
            }
        }
        return head.to_string();
    }
    if s.is_empty() {
        raw_name.trim().to_string()
    } else {
        s.to_string()
    }
}

/// 枚举 Windows 已安装的 OneCore (WinRT) + SAPI5（含 NaturalVoiceSAPIAdapter 动态自然语音）音色
pub fn list_system_voices() -> Vec<VoiceEntry> {
    let _ro = RoGuard::init_mta();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Ok(voices) = SpeechSynthesizer::AllVoices() {
        for i in 0..voices.Size().unwrap_or(0) {
            if let Ok(v) = voices.GetAt(i)
                && let (Ok(name), Ok(lang)) = (v.DisplayName(), v.Language())
            {
                let dn = name.to_string();
                let key = dn.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(VoiceEntry {
                        display_name: dn,
                        language: lang.to_string(),
                    });
                }
            }
        }
    }

    for v in list_sapi5_voices() {
        let key = v.display_name.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(v);
        }
    }
    out
}

/// 从注册表枚举 SAPI5 音色（含 NaturalVoiceSAPIAdapter 注册的 Azure/Edge 自然语音）
fn list_sapi5_registry_voices() -> Vec<VoiceEntry> {
    let mut out = Vec::new();
    const ROOTS: [(HKEY, &str); 3] = [
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Speech\\Voices\\Tokens",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Microsoft\\Speech\\Voices\\Tokens",
        ),
        (
            HKEY_CURRENT_USER,
            "SOFTWARE\\Microsoft\\Speech\\Voices\\Tokens",
        ),
    ];

    for (root, subkey) in ROOTS {
        let wide_sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey = HKEY::default();
        if unsafe {
            RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), Some(0), KEY_READ, &mut hkey).is_err()
        } {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let res = unsafe {
                RegEnumKeyExW(
                    hkey,
                    idx,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if res.is_err() {
                break;
            }
            idx += 1;
            let token_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let attr_path = format!("{subkey}\\{token_name}\\Attributes");
            let display_name = read_reg_string(root, &attr_path, "Name")
                .or_else(|| read_reg_string(root, &format!("{subkey}\\{token_name}"), ""))
                .unwrap_or(token_name);
            let lang_hex = read_reg_string(root, &attr_path, "Language").unwrap_or_default();
            let language = lcid_hex_to_bcp47(&lang_hex);
            if !display_name.trim().is_empty() {
                out.push(VoiceEntry {
                    display_name: display_name.trim().to_string(),
                    language,
                });
            }
        }
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    }
    out
}

fn read_reg_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let wide_sub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    unsafe {
        RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), Some(0), KEY_READ, &mut hkey)
            .ok()
            .ok()?;
    }
    let wide_val: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 512];
    let mut byte_len = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(wide_val.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok()
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if !ok || byte_len < 2 {
        return None;
    }
    let u16_len = (byte_len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..u16_len]);
    let trimmed = s.trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn lcid_hex_to_bcp47(raw: &str) -> String {
    let first = raw.split(';').next().unwrap_or("").trim();
    match u32::from_str_radix(first, 16).unwrap_or(0) {
        0x0804 => "zh-CN".into(),
        0x0404 => "zh-TW".into(),
        0x0C04 => "zh-HK".into(),
        0x0409 => "en-US".into(),
        0x0809 => "en-GB".into(),
        0x0411 => "ja-JP".into(),
        0x0412 => "ko-KR".into(),
        0x040C => "fr-FR".into(),
        0x0407 => "de-DE".into(),
        0x0C0A | 0x040A => "es-ES".into(),
        0x0419 => "ru-RU".into(),
        0x0416 | 0x0816 => "pt-BR".into(),
        0x0410 => "it-IT".into(),
        0x0401 => "ar-SA".into(),
        0x041E => "th-TH".into(),
        0x042A => "vi-VN".into(),
        _ => "en-US".into(),
    }
}

pub fn stop() {
    SPEAK_GEN.fetch_add(1, Ordering::SeqCst);
    SPEAKING.store(false, Ordering::Release);
    if let Ok(mut guard) = player_slot().lock()
        && let Some(player) = guard.take()
    {
        let _ = player.Pause();
        let _ = player.Close();
    }
}

const SPEECH_SKIP_LABELS: &[&str] = &[
    "音标",
    "音標",
    "读音",
    "讀音",
    "词性",
    "詞性",
    "part of speech",
    "pronunciation",
    "phonetics",
    "phonetic",
    "ipa",
    "pos",
    "発音",
    "品詞",
    "발음",
    "품사",
];

const SPEECH_STRIP_LABELS: &[&str] = &[
    "释义",
    "釋義",
    "词义",
    "詞義",
    "含义",
    "含義",
    "例句",
    "示例",
    "meanings",
    "meaning",
    "definitions",
    "definition",
    "examples",
    "example",
    "意味",
    "例文",
    "의미",
    "예문",
];

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let p_len = prefix.len();
    if s.len() < p_len || !s.is_char_boundary(p_len) {
        return None;
    }
    if s[..p_len].eq_ignore_ascii_case(prefix) {
        Some(&s[p_len..])
    } else {
        None
    }
}

fn strip_leading_decorators(line: &str) -> &str {
    let mut s = line.trim();
    loop {
        let prev = s;
        s = s.trim_start();
        for p in ["- ", "* ", "• ", "· ", "> ", "#", "**", "__", "`", "【", "["] {
            if let Some(rest) = s.strip_prefix(p) {
                s = rest.trim_start();
            }
        }
        if let Some(rest) = s.strip_prefix('*')
            && !rest.is_empty()
        {
            s = rest.trim_start();
        }
        if s == prev {
            break;
        }
    }
    s
}

fn match_line_label<'a>(line: &'a str, labels: &[&str], require_colon: bool) -> Option<&'a str> {
    let s = strip_leading_decorators(line);
    if s.is_empty() {
        return None;
    }
    for &label in labels {
        let Some(mut rest) = strip_prefix_ignore_ascii_case(s, label) else {
            continue;
        };
        loop {
            let prev = rest;
            for close in ["**", "__", "*", "`", "】", "]"] {
                if let Some(r) = rest.strip_prefix(close) {
                    rest = r;
                }
            }
            if rest == prev {
                break;
            }
        }
        rest = rest.trim_start();
        if let Some(after_colon) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) {
            let mut body = after_colon.trim_start();
            for close in ["**", "__", "*", "`"] {
                if let Some(r) = body.strip_prefix(close) {
                    body = r.trim_start();
                }
            }
            return Some(body);
        }
        if !require_colon
            && (rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('[')
                || s[label.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace()))
        {
            return Some(rest);
        }
    }
    None
}

fn clean_markdown_and_spaces(s: &str) -> String {
    let mut cleaned = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if matches!(ch, '*' | '`') {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    cleaned.trim().to_string()
}

/// 判断文本是否包含词典模式结构（音标/词性/释义/例句等）
pub fn has_dictionary_structure(text: &str) -> bool {
    text.lines().any(|line| {
        match_line_label(line, SPEECH_SKIP_LABELS, false).is_some()
            || match_line_label(line, SPEECH_STRIP_LABELS, true).is_some()
    })
}

/// 朗读前清洗文本：
/// - 整行跳过音标/读音/词性等不适合朗读的元数据行
/// - 剥离「释义：」「例句：」「Meaning:」「Example:」等行首字段标签仅保留正文
/// - 清除残余 Markdown 符号（`**`、`*`、`` ` ``）并合并多余空白
pub fn sanitize_for_speech(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if match_line_label(line, SPEECH_SKIP_LABELS, false).is_some() {
            continue;
        }
        let raw_body = match_line_label(line, SPEECH_STRIP_LABELS, true).unwrap_or(line);
        let cleaned = clean_markdown_and_spaces(raw_body);
        if !cleaned.is_empty() {
            lines.push(cleaned);
        }
    }
    lines.join("\n")
}

/// 异步朗读文本（优先匹配用户为该语种指定的音色，未指定时按 `lang_code` 自动匹配系统 WinRT/SAPI5 音色）
pub fn speak_async_for_lang(
    text: String,
    lang_code: String,
    preferred_voice: String,
    secondary_en_voice: String,
    rate_percent: i32,
    on_done: impl FnOnce(Result<(), String>) + Send + 'static,
) {
    stop();
    let clean = text.trim().to_string();
    if clean.is_empty() {
        on_done(Ok(()));
        return;
    }

    let my_gen = SPEAK_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    SPEAKING.store(true, Ordering::Release);

    std::thread::Builder::new()
        .name("qt-tts".into())
        .spawn(move || {
            let res = speak_blocking(
                &clean,
                &lang_code,
                &preferred_voice,
                &secondary_en_voice,
                rate_percent,
                my_gen,
            );
            if SPEAK_GEN.load(Ordering::Acquire) == my_gen {
                SPEAKING.store(false, Ordering::Release);
            }
            on_done(res);
        })
        .ok();
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
    )
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// 若文本同时包含 CJK 与英文单词且提供了独立英文音色，则生成中英混排 SSML
pub fn build_mixed_ssml(
    text: &str,
    primary_voice: &str,
    primary_lang: &str,
    en_voice: &str,
    rate: f64,
) -> Option<String> {
    if primary_voice.is_empty() || en_voice.is_empty() || primary_voice.eq_ignore_ascii_case(en_voice)
    {
        return None;
    }
    if primary_lang.to_ascii_lowercase().starts_with("en") {
        return None;
    }
    let has_cjk = text.chars().any(is_cjk_char);
    let has_en = text.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 2;
    if !has_cjk || !has_en {
        return None;
    }

    let mut segments: Vec<(bool, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_is_en: Option<bool> = None;

    for c in text.chars() {
        let next_is_en = if is_cjk_char(c) {
            Some(false)
        } else if c.is_ascii_alphabetic() {
            Some(true)
        } else {
            cur_is_en
        };
        if let (Some(prev), Some(next)) = (cur_is_en, next_is_en)
            && prev != next
            && !cur.is_empty()
        {
            segments.push((prev, std::mem::take(&mut cur)));
        }
        if next_is_en.is_some() {
            cur_is_en = next_is_en;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        segments.push((cur_is_en.unwrap_or(false), cur));
    }

    let rate_pct = ((rate * 100.0).round() as i32).clamp(50, 300);
    let mut ssml = format!(
        "<speak version=\"1.0\" xmlns=\"http://www.w3.org/2001/10/synthesis\" xml:lang=\"{}\">",
        escape_xml(primary_lang)
    );
    for (is_en, seg) in segments {
        if seg.trim().is_empty() {
            continue;
        }
        let voice = if is_en { en_voice } else { primary_voice };
        ssml.push_str(&format!(
            "<voice name=\"{}\"><prosody rate=\"{rate_pct}%\">{}</prosody></voice>",
            escape_xml(voice),
            escape_xml(&seg)
        ));
    }
    ssml.push_str("</speak>");
    Some(ssml)
}

fn find_winrt_voice(preferred: &str) -> Option<VoiceInformation> {
    let want = preferred.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    let voices = SpeechSynthesizer::AllVoices().ok()?;
    for i in 0..voices.Size().unwrap_or(0) {
        if let Ok(v) = voices.GetAt(i)
            && let Ok(name) = v.DisplayName()
            && name.to_string().to_ascii_lowercase().contains(&want)
        {
            return Some(v);
        }
    }
    None
}

fn find_winrt_en_voice_name(preferred_en: &str) -> Option<String> {
    if let Some(v) = find_winrt_voice(preferred_en) {
        return v.DisplayName().ok().map(|s| s.to_string());
    }
    let voices = SpeechSynthesizer::AllVoices().ok()?;
    for i in 0..voices.Size().unwrap_or(0) {
        if let Ok(v) = voices.GetAt(i)
            && let Ok(lang) = v.Language()
            && lang.to_string().to_ascii_lowercase().starts_with("en")
            && let Ok(name) = v.DisplayName()
        {
            return Some(name.to_string());
        }
    }
    None
}

fn find_winrt_voice_by_lang(lang_code: &str) -> Option<VoiceInformation> {
    let want = lang_code.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    let voices = SpeechSynthesizer::AllVoices().ok()?;
    for i in 0..voices.Size().unwrap_or(0) {
        if let Ok(v) = voices.GetAt(i)
            && let Ok(lang) = v.Language()
        {
            let lo = lang.to_string().to_ascii_lowercase();
            if lo == want || lo.starts_with(&format!("{want}-")) || lo.starts_with(&want) {
                return Some(v);
            }
        }
    }
    None
}

fn speak_blocking(
    text: &str,
    lang_code: &str,
    preferred_voice: &str,
    secondary_en_voice: &str,
    rate_percent: i32,
    my_gen: u64,
) -> Result<(), String> {
    let _ro = RoGuard::init_mta();
    let start = Instant::now();
    let rate = (1.0 + (rate_percent.clamp(-50, 200) as f64) / 100.0).clamp(0.5, 3.0);

    // 若用户指定了仅存在于 SAPI5（如 NaturalVoiceSAPIAdapter）的音色，走 SAPI5 COM 原生播放通道
    let clean_pref = strip_sapi_prefix(preferred_voice);
    let mut winrt_match = find_winrt_voice(clean_pref);
    if !clean_pref.is_empty() && winrt_match.is_none() {
        let sapi_voices = list_sapi5_voices();
        let want = clean_pref.to_ascii_lowercase();
        if let Some(sv) = sapi_voices
            .iter()
            .find(|v| v.display_name.to_ascii_lowercase().contains(&want))
        {
            return speak_via_sapi5(text, &sv.display_name, rate_percent, my_gen, start);
        }
    }
    // 未显式指定音色（或指定音色未命中）时，按语种代码自动匹配对应系统音色
    if winrt_match.is_none() && !lang_code.trim().is_empty() {
        winrt_match = find_winrt_voice_by_lang(lang_code);
        if winrt_match.is_none() {
            let want = lang_code.trim().to_ascii_lowercase();
            let sapi_voices = list_sapi5_voices();
            if let Some(sv) = sapi_voices.iter().find(|v| {
                let lo = v.language.to_ascii_lowercase();
                lo == want || lo.starts_with(&format!("{want}-")) || lo.starts_with(&want)
            }) {
                return speak_via_sapi5(text, &sv.display_name, rate_percent, my_gen, start);
            }
        }
    }

    let synth = SpeechSynthesizer::new().map_err(|e| format!("初始化系统朗读失败：{e}"))?;
    if let Some(v) = winrt_match {
        let _ = synth.SetVoice(&v);
    }

    if let Ok(opts) = synth.Options() {
        let _ = opts.SetSpeakingRate(rate);
    }

    let primary_voice_name = synth
        .Voice()
        .and_then(|v| v.DisplayName())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let primary_lang = synth
        .Voice()
        .and_then(|v| v.Language())
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "zh-CN".into());
    let en_voice_name = find_winrt_en_voice_name(secondary_en_voice).unwrap_or_default();

    let ssml = build_mixed_ssml(text, &primary_voice_name, &primary_lang, &en_voice_name, rate);
    let async_op = match ssml {
        Some(ref doc) => synth
            .SynthesizeSsmlToStreamAsync(&HSTRING::from(doc.as_str()))
            .or_else(|_| synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))),
        None => synth.SynthesizeTextToStreamAsync(&HSTRING::from(text)),
    }
    .map_err(|e| format!("语音合成启动失败：{e}"))?;

    // 合成阶段与起播阶段共享同一个 8 秒超时守卫（P1-19；AsyncStatus: 0=Started, 1=Completed, 2=Canceled, 3=Error）
    loop {
        if SPEAK_GEN.load(Ordering::Acquire) != my_gen {
            let _ = async_op.Cancel();
            let _ = synth.Close();
            return Ok(());
        }
        match async_op.Status().map(|s| s.0).unwrap_or(3) {
            1 => break,
            2 => {
                let _ = synth.Close();
                return Ok(());
            }
            3 => {
                let _ = synth.Close();
                return Err("语音合成失败".into());
            }
            _ => {
                if start.elapsed() > STARTUP_TIMEOUT {
                    let _ = async_op.Cancel();
                    let _ = synth.Close();
                    return Err("朗读超时（8 秒内未完成语音合成）".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    let stream = async_op
        .GetResults()
        .map_err(|e| {
            let _ = synth.Close();
            format!("获取语音合成流失败：{e}")
        })?;

    if SPEAK_GEN.load(Ordering::Acquire) != my_gen {
        let _ = stream.Close();
        let _ = synth.Close();
        return Ok(());
    }

    let content_type = stream
        .ContentType()
        .unwrap_or_else(|_| HSTRING::from("audio/wav"));
    let source = MediaSource::CreateFromStream(&stream, &content_type).map_err(|e| {
        let _ = stream.Close();
        let _ = synth.Close();
        format!("创建音频源失败：{e}")
    })?;

    let player = MediaPlayer::new().map_err(|e| {
        let _ = source.Close();
        let _ = stream.Close();
        let _ = synth.Close();
        format!("创建播放器失败：{e}")
    })?;

    // 绑定 MediaEnded 事件，避免 <60ms 短词在首次轮询前已播完导致误报超时（P1-19）
    let ended = Arc::new(AtomicBool::new(false));
    let ended_cb = ended.clone();
    let _ended_token = player.MediaEnded(&TypedEventHandler::new(move |_, _| {
        ended_cb.store(true, Ordering::Release);
        Ok(())
    }));

    if let Err(e) = player.SetSource(&source) {
        let _ = player.Close();
        let _ = source.Close();
        let _ = stream.Close();
        let _ = synth.Close();
        return Err(format!("设置音频源失败：{e}"));
    }
    if SPEAK_GEN.load(Ordering::Acquire) != my_gen {
        let _ = player.Close();
        let _ = source.Close();
        let _ = stream.Close();
        let _ = synth.Close();
        return Ok(());
    }
    if let Err(e) = player.Play() {
        let _ = player.Close();
        let _ = source.Close();
        let _ = stream.Close();
        let _ = synth.Close();
        return Err(format!("开始播放失败：{e}"));
    }

    match try_install_player_if_current(player_slot(), &SPEAK_GEN, my_gen, player.clone()) {
        Ok(Some(prev)) => {
            let _ = prev.Pause();
            let _ = prev.Close();
        }
        Ok(None) => {}
        Err(stale) => {
            let _ = stale.Pause();
            let _ = stale.Close();
            let _ = source.Close();
            let _ = stream.Close();
            let _ = synth.Close();
            return Ok(());
        }
    }

    let mut ever_played = false;
    loop {
        if SPEAK_GEN.load(Ordering::Acquire) != my_gen || ended.load(Ordering::Acquire) {
            break;
        }
        let state = player
            .PlaybackSession()
            .and_then(|s| s.PlaybackState())
            .unwrap_or(MediaPlaybackState::None);

        if state == MediaPlaybackState::Playing {
            ever_played = true;
        } else if ever_played
            && (state == MediaPlaybackState::Paused || state == MediaPlaybackState::None)
        {
            break;
        } else if !ever_played && start.elapsed() > STARTUP_TIMEOUT {
            if SPEAK_GEN
                .compare_exchange(
                    my_gen,
                    my_gen.wrapping_add(1),
                    Ordering::SeqCst,
                    Ordering::Acquire,
                )
                .is_ok()
            {
                SPEAKING.store(false, Ordering::Release);
                let _ = take_player_if_current(player_slot(), &SPEAK_GEN, my_gen.wrapping_add(1));
            }
            let _ = player.Pause();
            let _ = player.Close();
            let _ = source.Close();
            let _ = stream.Close();
            let _ = synth.Close();
            return Err("朗读超时（8 秒内未成功起播）".into());
        }
        if start.elapsed() > Duration::from_secs(180) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    if let Some(p) = take_player_if_current(player_slot(), &SPEAK_GEN, my_gen) {
        let _ = p.Close();
    }
    let _ = source.Close();
    let _ = stream.Close();
    let _ = synth.Close();
    Ok(())
}

/// 原生 SAPI5 COM 播放通道（在 STA 线程上通过 `ISpObjectTokenCategory::EnumTokens` + `ISpVoice` 直接驱动，
/// 完整支持 NaturalVoiceSAPIAdapter 离线自然语音，零 PowerShell 启动延迟，支持即时中断与 8s 起播超时）
fn speak_via_sapi5(
    text: &str,
    voice_name: &str,
    rate_percent: i32,
    my_gen: u64,
    start: Instant,
) -> Result<(), String> {
    let text_owned = text.to_string();
    let voice_owned = strip_sapi_prefix(voice_name).to_string();
    let sapi_rate = (((rate_percent.clamp(-50, 200) as f64) / 20.0).round() as i32).clamp(-10, 10);

    let handle = std::thread::Builder::new()
        .name("qt-sapi-speak".into())
        .spawn(move || -> Result<(), String> {
            let _com = StaComGuard::init();
            let cat: ISpObjectTokenCategory =
                unsafe { CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL) }
                    .map_err(|e| format!("初始化 SAPI5 语音目录失败：{e}"))?;
            unsafe { cat.SetId(SPCAT_VOICES, false) }
                .map_err(|e| format!("打开 SAPI5 语音目录失败：{e}"))?;
            let tokens = unsafe { cat.EnumTokens(PCWSTR::null(), PCWSTR::null()) }
                .map_err(|e| format!("枚举 SAPI5 音色失败：{e}"))?;
            let mut count = 0u32;
            let _ = unsafe { tokens.GetCount(&mut count) };

            let want = voice_owned.to_ascii_lowercase();
            let mut matched: Option<ISpObjectToken> = None;
            for i in 0..count {
                if let Ok(tok) = unsafe { tokens.Item(i) }
                    && let Some(info) = read_sapi_token_info(&tok)
                    && info.display_name.to_ascii_lowercase().contains(&want)
                {
                    matched = Some(tok);
                    break;
                }
            }
            let token = matched.ok_or_else(|| format!("未找到 SAPI5 音色：{voice_owned}"))?;

            let sp_voice: ISpVoice = unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) }
                .map_err(|e| format!("创建 SAPI5 播放器失败：{e}"))?;
            unsafe { sp_voice.SetVoice(&token) }
                .map_err(|e| format!("切换 SAPI5 音色失败：{e}"))?;
            let _ = unsafe { sp_voice.SetRate(sapi_rate) };

            let wide: Vec<u16> = text_owned.encode_utf16().chain(std::iter::once(0)).collect();
            let flags = sapi_speak_flags();
            unsafe { sp_voice.Speak(PCWSTR(wide.as_ptr()), flags, None) }
                .map_err(|e| format!("SAPI5 启动朗读失败：{e}"))?;

            let mut ever_spoke = false;
            loop {
                if SPEAK_GEN.load(Ordering::Acquire) != my_gen {
                    let _ = unsafe { sp_voice.Speak(PCWSTR::null(), flags, None) };
                    return Ok(());
                }
                let mut st = SPVOICESTATUS::default();
                if unsafe { sp_voice.GetStatus(&mut st, std::ptr::null_mut()) }.is_ok() {
                    if st.dwRunningState == SPRS_DONE.0 as u32 {
                        break;
                    }
                    if st.dwRunningState == SPRS_IS_SPEAKING.0 as u32 {
                        ever_spoke = true;
                    }
                }
                if !ever_spoke && start.elapsed() > STARTUP_TIMEOUT {
                    let _ = unsafe { sp_voice.Speak(PCWSTR::null(), flags, None) };
                    return Err("朗读超时（8 秒内未成功起播）".into());
                }
                if start.elapsed() > Duration::from_secs(180) {
                    logger::log("SAPI5 TTS exceeded 180s limit, stopping");
                    let _ = unsafe { sp_voice.Speak(PCWSTR::null(), flags, None) };
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(())
        })
        .map_err(|e| format!("启动 SAPI5 线程失败：{e}"))?;

    handle
        .join()
        .map_err(|_| "SAPI5 朗读线程异常退出".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_mixed_ssml_splits_cjk_and_english_runs() {
        let ssml = build_mixed_ssml(
            "使用 Rust 编写 QuickTrans",
            "Microsoft Xiaoxiao",
            "zh-CN",
            "Microsoft Aria",
            1.5,
        )
        .expect("should generate mixed SSML");
        assert!(ssml.contains("Microsoft Xiaoxiao"));
        assert!(ssml.contains("Microsoft Aria"));
        assert!(ssml.contains("rate=\"150%\""));
        assert!(ssml.contains("Rust"));

        // 纯中文不需要混排 SSML
        assert!(
            build_mixed_ssml("你好世界", "Microsoft Xiaoxiao", "zh-CN", "Microsoft Aria", 1.0)
                .is_none()
        );
    }

    #[test]
    fn natural_voice_detection_and_short_label() {
        assert!(is_natural_voice(
            "Microsoft Xiaoxiao (Natural) - Chinese (Mainland)"
        ));
        assert!(is_natural_voice(
            "Microsoft Xiaoxiao Online (Natural) - Chinese (Mainland)"
        ));
        assert!(is_natural_voice("Microsoft Aria Neural"));
        assert!(!is_natural_voice(
            "Microsoft Huihui Desktop - Chinese (Simplified)"
        ));
        assert!(!is_natural_voice("Microsoft Zira"));

        assert_eq!(
            format_voice_short_label("Microsoft Xiaoxiao (Natural) - Chinese (Mainland)"),
            "Xiaoxiao (Natural) · Mainland"
        );
        assert_eq!(
            format_voice_short_label("Microsoft Xiaoxiao Online (Natural) - Chinese (Mainland)"),
            "Xiaoxiao Online (Natural) · Mainland"
        );
        assert_eq!(
            format_voice_short_label("[SAPI5] Microsoft Huihui Desktop - Chinese (Simplified)"),
            "Huihui Desktop · Simplified"
        );
        assert_eq!(format_voice_short_label("Microsoft Zira"), "Zira");
    }

    #[test]
    fn sanitize_for_speech_cleans_dictionary_and_markdown() {
        let zh_dict = "\
- **音标**：/ˌɪmplɪmenˈteɪʃən/
**词性**：n.
- **释义**：实现；执行；`implementation`
例句：The **implementation** of the plan took months.（该计划的实施花了几个月。）";
        assert!(has_dictionary_structure(zh_dict));
        assert_eq!(
            sanitize_for_speech(zh_dict),
            "实现；执行；implementation\nThe implementation of the plan took months.（该计划的实施花了几个月。）"
        );

        let en_dict = "\
IPA: /ˈæp.əl/
Part of speech: noun
Meaning: a   *round* fruit
Example: She ate an `apple`.";
        assert!(has_dictionary_structure(en_dict));
        assert_eq!(
            sanitize_for_speech(en_dict),
            "a round fruit\nShe ate an apple."
        );

        let plain = "你好，**世界**！  这是测试。";
        assert!(!has_dictionary_structure(plain));
        assert_eq!(sanitize_for_speech(plain), "你好，世界！ 这是测试。");
    }

    #[test]
    fn strip_sapi_prefix_handles_non_ascii_voice_names() {
        assert_eq!(strip_sapi_prefix("微软晓晓"), "微软晓晓");
        assert_eq!(format_voice_short_label("微软晓晓"), "微软晓晓");
        assert_eq!(strip_sapi_prefix("[SAPI5] 微软晓晓"), "微软晓晓");
        assert_eq!(strip_sapi_prefix("[sapi5] 微软晓晓"), "微软晓晓");
        assert_eq!(format_voice_short_label("[SAPI5] 微软晓晓"), "微软晓晓");
        assert_eq!(strip_sapi_prefix("日本語ボイス"), "日本語ボイス");
    }

    #[test]
    fn sapi_flags_include_not_xml_and_slot_guard_prevents_stale_overwrite() {
        let flags = sapi_speak_flags();
        assert_ne!(flags & (SPF_ASYNC.0 as u32), 0);
        assert_ne!(flags & (SPF_PURGEBEFORESPEAK.0 as u32), 0);
        assert_ne!(flags & (SPF_IS_NOT_XML.0 as u32), 0);

        let slot: Mutex<Option<&'static str>> = Mutex::new(None);
        let generation = AtomicU64::new(1);

        // 代次匹配：成功写入
        assert_eq!(try_install_player_if_current(&slot, &generation, 1, "p1"), Ok(None));
        // 新朗读推进代次并写入 p2，应返回被替换的 p1 供锁外释放
        generation.store(2, Ordering::Release);
        assert_eq!(try_install_player_if_current(&slot, &generation, 2, "p2"), Ok(Some("p1")));
        // 过期代次 1 试图写入 stale：必须拒绝并原样返回，且不得覆盖 p2
        assert_eq!(
            try_install_player_if_current(&slot, &generation, 1, "stale_p1"),
            Err("stale_p1")
        );
        // 过期代次 1 试图释放槽位：不得误清 p2
        assert_eq!(take_player_if_current(&slot, &generation, 1), None);
        // 当前代次 2 才能正常取出释放
        assert_eq!(take_player_if_current(&slot, &generation, 2), Some("p2"));
    }
}
