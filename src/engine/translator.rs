use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use md5::{Digest as _, Md5};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::core::config::AppConfig;
use crate::core::logger;

const VISION_SRC_MARKER: &str = "[SRC]";
const VISION_TGT_MARKER: &str = "[TGT]";
const SAKURA_SYSTEM_PROMPT: &str = "你是一个轻小说翻译模型，可以流畅通顺地以日本轻小说的风格将日文翻译成简体中文，并联系上下文正确使用人称代词，不擅自添加原文中没有的代词。";

static SHARED_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

fn http_client() -> &'static reqwest::Client {
    SHARED_HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_else(|e| {
                logger::log(format!("Failed to build translation http client: {e}"));
                reqwest::Client::new()
            })
    })
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SamplingProfile {
    pub temperature: f64,
    pub top_p: f64,
    pub top_k: i32,
    pub repeat_penalty: f64,
    pub disable_thinking: bool,
}

pub fn map_language_en(name: &str) -> &str {
    match name {
        "简体中文" => "Simplified Chinese",
        "繁体中文" | "繁體中文" => "Traditional Chinese",
        "英语" | "英文" => "English",
        "日语" | "日文" => "Japanese",
        "韩语" | "韩文" => "Korean",
        "法语" => "French",
        "德语" => "German",
        "西班牙语" => "Spanish",
        "俄语" => "Russian",
        "葡萄牙语" => "Portuguese",
        "意大利语" => "Italian",
        "阿拉伯语" => "Arabic",
        "泰语" => "Thai",
        "越南语" => "Vietnamese",
        other => other,
    }
}

pub fn supports_prompt_modes(cfg: &AppConfig) -> bool {
    if !cfg.engine.eq_ignore_ascii_case("api") {
        return true;
    }
    !matches!(
        cfg.api_type.trim().to_ascii_lowercase().as_str(),
        "baidu" | "youdao" | "google" | "bing" | "deepl" | "tencent"
    )
}

const TRANSLATION_ONLY_MODEL_KEYWORDS: &[&str] = &[
    "hy-mt",
    "hunyuan-mt",
    "hunyuanocr",
    "hyocr",
    "translategemma",
    "sakura",
    "plamo-translate",
    "nllb",
    "m2m100",
    "opus-mt",
];

fn is_translation_only_model_name(name: &str) -> bool {
    let lo = name.trim().to_ascii_lowercase();
    if lo.is_empty() {
        return false;
    }
    let norm = lo.replace('_', "-");
    (lo.contains("plamo") && lo.contains("translate"))
        || TRANSLATION_ONLY_MODEL_KEYWORDS
            .iter()
            .any(|kw| lo.contains(kw) || norm.contains(kw))
}

fn friendly_model_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('\\') || trimmed.contains('/') {
        let p = std::path::Path::new(trimmed);
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            && !stem.trim().is_empty()
        {
            return stem.trim().to_string();
        }
    }
    trimmed
        .strip_suffix(".gguf")
        .or_else(|| trimmed.strip_suffix(".GGUF"))
        .unwrap_or(trimmed)
        .to_string()
}

/// 判断当前所选翻译引擎/模型是否支持润色与解释模式，并返回 `(是否支持, 当前模型或引擎显示名)`
pub fn current_model_supports_polish_explain(cfg: &AppConfig) -> (bool, String) {
    if cfg.engine.eq_ignore_ascii_case("api") {
        let api_type = cfg.api_type.trim().to_ascii_lowercase();
        let traditional = match api_type.as_str() {
            "baidu" => Some("百度翻译"),
            "youdao" => Some("有道智云"),
            "google" => Some("谷歌免费翻译"),
            "bing" => Some("必应翻译"),
            "deepl" => Some("DeepL"),
            "tencent" => Some("腾讯翻译"),
            _ => None,
        };
        if let Some(engine_name) = traditional {
            return (false, engine_name.to_string());
        }
        let model_label = if !cfg.api_model.trim().is_empty() {
            friendly_model_label(&cfg.api_model)
        } else if !cfg.active_profile.trim().is_empty() {
            cfg.active_profile.trim().to_string()
        } else {
            "OpenAI 兼容 API".to_string()
        };
        if is_translation_only_model_name(&cfg.api_model) {
            return (false, model_label);
        }
        return (true, model_label);
    }

    let raw_local = cfg.active_local_model_name().trim();
    let label = if raw_local.is_empty() {
        if cfg.is_vision_work_mode() {
            "本地视觉模型".to_string()
        } else {
            "本地模型".to_string()
        }
    } else {
        friendly_model_label(raw_local)
    };
    if is_translation_only_model_name(raw_local) {
        (false, label)
    } else {
        (true, label)
    }
}

/// 清理润色/解释输出中裸露的 Markdown 粗体星号 `**`，保留单星号与代码/数学符号
pub fn strip_markdown_bold(text: &str) -> String {
    text.replace("**", "")
}

pub fn is_single_english_word(text: &str) -> bool {
    let s = text.trim();
    if s.len() < 2 || s.len() > 32 {
        return false;
    }
    let bytes = s.as_bytes();
    let mut has_letter = false;
    let mut sep_count = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_alphabetic() {
            has_letter = true;
        } else if (b == b'-' || b == b'\'') && i > 0 && i + 1 < bytes.len() {
            sep_count += 1;
            if sep_count > 2 {
                return false;
            }
        } else {
            return false;
        }
    }
    has_letter
}

pub fn is_hunyuan_ocr_model(model_name: Option<&str>) -> bool {
    model_name.is_some_and(|m| {
        let lo = m.to_ascii_lowercase();
        lo.contains("hunyuanocr") || lo.contains("hyocr")
    })
}

fn is_sakura_model(model_name: Option<&str>) -> bool {
    model_name.is_some_and(|m| m.to_ascii_lowercase().contains("sakura"))
}

fn is_plamo_translate_model(model_name: Option<&str>) -> bool {
    model_name.is_some_and(|m| {
        let lo = m.to_ascii_lowercase();
        lo.contains("plamo") && lo.contains("translate")
    })
}

fn plamo_target_code(target: &str) -> Option<&'static str> {
    match target {
        "简体中文" => Some("zh"),
        "繁体中文" | "繁體中文" => Some("zh-Hant"),
        "英语" | "英文" => Some("en"),
        "日语" | "日文" => Some("ja"),
        "韩语" | "韩文" => Some("ko"),
        _ => None,
    }
}

pub fn get_sampling_profile(
    model_name: Option<&str>,
    mode: &str,
    is_vision: bool,
) -> SamplingProfile {
    if is_hunyuan_ocr_model(model_name) {
        return SamplingProfile {
            temperature: 0.0,
            top_p: 1.0,
            top_k: 20,
            repeat_penalty: 1.02,
            disable_thinking: true,
        };
    }
    if is_vision {
        return SamplingProfile {
            temperature: 0.15,
            top_p: 0.8,
            top_k: 20,
            repeat_penalty: 1.05,
            disable_thinking: true,
        };
    }
    let is_trans = mode.eq_ignore_ascii_case("translate");
    if is_sakura_model(model_name) && is_trans {
        return SamplingProfile {
            temperature: 0.10,
            top_p: 0.3,
            top_k: 40,
            repeat_penalty: 1.05,
            disable_thinking: true,
        };
    }
    if is_plamo_translate_model(model_name) && is_trans {
        return SamplingProfile {
            temperature: 0.15,
            top_p: 0.8,
            top_k: 20,
            repeat_penalty: 1.02,
            disable_thinking: true,
        };
    }
    let lo = model_name.unwrap_or("").to_ascii_lowercase();
    if (lo.contains("hy-mt") || lo.contains("translategemma")) && is_trans {
        return SamplingProfile {
            temperature: 0.20,
            top_p: 0.8,
            top_k: 20,
            repeat_penalty: 1.05,
            disable_thinking: true,
        };
    }
    if lo.contains("gemma-3") || lo.contains("gemma3") {
        return SamplingProfile {
            temperature: 0.25,
            top_p: 0.85,
            top_k: 40,
            repeat_penalty: 1.05,
            disable_thinking: true,
        };
    }
    SamplingProfile {
        temperature: if is_trans { 0.30 } else { 0.25 },
        top_p: 0.8,
        top_k: 20,
        repeat_penalty: 1.05,
        disable_thinking: true,
    }
}

pub fn build_prompt(text: &str, target_language: &str, mode: &str, word_dict: bool) -> String {
    let lang = map_language_en(target_language);

    if mode.eq_ignore_ascii_case("polish") {
        let src_lang_code = detect_tts_lang_code(text);
        if src_lang_code == "zh" || is_mostly_chinese(text) {
            return format!(
                "仅用简体中文润色以下文本，保持原意、不要翻译成其他语言、不要添加任何解释或 Markdown 符号（如 **）。只输出润色后的正文：\n\n{text}"
            );
        }
        let orig_lang_en = match src_lang_code {
            "ja" => "Japanese",
            "ko" => "Korean",
            "ru" => "Russian",
            "fr" => "French",
            "de" => "German",
            "es" => "Spanish",
            "pt" => "Portuguese",
            "it" => "Italian",
            "ar" => "Arabic",
            "th" => "Thai",
            "vi" => "Vietnamese",
            _ => "English",
        };
        return format!(
            "Rewrite and polish the following text ONLY in its original language ({orig_lang_en}) to make it natural, clear, and idiomatic. Keep the exact original meaning, do NOT translate it into another language, and do NOT add explanations, preamble, or Markdown symbols (such as **). Reply with the polished text only:\n\n{text}"
        );
    }
    if mode.eq_ignore_ascii_case("explain") {
        return format!(
            "Explain the following text, term, or code snippet concisely in {lang}. Be direct and structured, without unnecessary preamble or Markdown bold markers (**).\n\n{text}"
        );
    }
    if word_dict && is_single_english_word(text) {
        let word = text.trim();
        if target_language == "简体中文" {
            return format!(
                "参照下面的词典格式，解释英文单词 \"{word}\"（简体中文）。只输出结果，不要多余说明。\n\n\
                 示例（apple）：\n\
                 音标：/ˈæp.əl/\n\
                 词性：n.\n\
                 释义：苹果；苹果树\n\
                 例句：She ate an apple for breakfast.（她早餐吃了一个苹果。）\n\n\
                 现在请解释 \"{word}\"："
            );
        }
        if target_language == "繁体中文" || target_language == "繁體中文" {
            return format!(
                "參照下面的詞典格式，解釋英文單詞 \"{word}\"（繁體中文）。只輸出結果，不要多餘說明。\n\n\
                 範例（apple）：\n\
                 音標：/ˈæp.əl/\n\
                 詞性：n.\n\
                 釋義：蘋果；蘋果樹\n\
                 例句：She ate an apple for breakfast.（她早餐吃了一個蘋果。）\n\n\
                 現在請解釋 \"{word}\"："
            );
        }
        return format!(
            "Follow the exact 4-line dictionary format below to explain the English word \"{word}\" in {lang}. \
             Always include the IPA line. Reply with the entry only, no preamble.\n\n\
             Example (apple):\n\
             IPA: /ˈæp.əl/\n\
             POS: n.\n\
             Meaning: a round fruit with red or green skin\n\
             Example: She ate an apple for breakfast.\n\n\
             Now explain \"{word}\":"
        );
    }

    format!(
        "Translate the following text into {lang}. Output ONLY the {lang} translation. \
         Do NOT keep or copy the source text untranslated, do NOT repeat or explain these instructions, \
         and do NOT add any preamble or commentary.\n\n{text}"
    )
}

/// 判断本地翻译是否启用重复复读熔断器：与 `build_messages` 同口径，
/// 仅在翻译模式且未实际进入单英文单词词典模式时开启，避免误杀词典/润色/解释输出。
fn should_detect_repetition(text: &str, mode: &str, allow_word_dict: bool) -> bool {
    mode.eq_ignore_ascii_case("translate") && !(allow_word_dict && is_single_english_word(text))
}

pub fn build_messages(
    text: &str,
    target: &str,
    mode: &str,
    allow_word_dict: bool,
    model_name: Option<&str>,
) -> Vec<Value> {
    let is_trans_req = should_detect_repetition(text, mode, allow_word_dict);

    if is_trans_req {
        if is_sakura_model(model_name) && target == "简体中文" && is_mostly_japanese(text) {
            return vec![
                json!({ "role": "system", "content": SAKURA_SYSTEM_PROMPT }),
                json!({ "role": "user", "content": format!("将下面的日文文本翻译成中文：{text}") }),
            ];
        }
        if is_plamo_translate_model(model_name)
            && let Some(target_code) = plamo_target_code(target)
        {
            let source_code = if is_mostly_japanese(text) {
                "ja"
            } else if is_mostly_chinese(text) {
                "zh"
            } else {
                "en"
            };
            return vec![
                json!({
                    "role": "system",
                    "content": format!("[plamo-translate]\ntarget_lang={target_code}\nsource_lang={source_code}\n---")
                }),
                json!({ "role": "user", "content": text }),
            ];
        }
        if is_hunyuan_ocr_model(model_name) {
            return vec![json!({
                "role": "user",
                "content": format!("将下面这段文字直接翻译成自然{target}，只输出译文正文，不要保留原文或添加任何解释：\n\n{text}")
            })];
        }
    }

    vec![json!({ "role": "user", "content": build_prompt(text, target, mode, allow_word_dict) })]
}

// ==================== 语种检测与双向目标推导 ====================

pub fn is_mostly_japanese(text: &str) -> bool {
    let mut kana = 0usize;
    let mut han = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x3040..=0x30FF).contains(&u) || (0xFF66..=0xFF9D).contains(&u) {
            kana += 1;
        } else if (0x4E00..=0x9FFF).contains(&u) || (0x3400..=0x4DBF).contains(&u) {
            han += 1;
        }
    }
    let total = kana + han;
    kana >= 2 && total >= 2 && kana * 100 >= total * 25
}

/// 词级降权中文判定：英文编程标识符（含 . / _ / - 或内部大写）权重 0.45（完整复刻 C# IsMostlyChinese）
pub fn is_mostly_chinese(text: &str) -> bool {
    if text.trim().is_empty() || is_mostly_japanese(text) {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut han = 0usize;
    let mut hangul = 0usize;
    let mut kana = 0usize;
    let mut other_units = 0.0_f64;

    let mut in_word = false;
    let mut word_has_letter = false;
    let mut word_has_sep = false;
    let mut word_has_internal_upper = false;
    let mut word_letter_idx = 0usize;

    let flush_word = |in_w: &mut bool,
                      has_l: &mut bool,
                      has_s: &mut bool,
                      has_u: &mut bool,
                      l_idx: &mut usize,
                      units: &mut f64| {
        if !*in_w {
            return;
        }
        if *has_l {
            let is_code_like = *has_s || *has_u;
            *units += if is_code_like { 0.45 } else { 1.0 };
        }
        *in_w = false;
        *has_l = false;
        *has_s = false;
        *has_u = false;
        *l_idx = 0;
    };

    for (i, &c) in chars.iter().enumerate() {
        let u = c as u32;
        if (0x4E00..=0x9FFF).contains(&u) || (0x3400..=0x4DBF).contains(&u) {
            flush_word(
                &mut in_word,
                &mut word_has_letter,
                &mut word_has_sep,
                &mut word_has_internal_upper,
                &mut word_letter_idx,
                &mut other_units,
            );
            han += 1;
        } else if (0xAC00..=0xD7AF).contains(&u) {
            flush_word(
                &mut in_word,
                &mut word_has_letter,
                &mut word_has_sep,
                &mut word_has_internal_upper,
                &mut word_letter_idx,
                &mut other_units,
            );
            hangul += 1;
        } else if (0x3040..=0x30FF).contains(&u) || (0xFF66..=0xFF9D).contains(&u) {
            flush_word(
                &mut in_word,
                &mut word_has_letter,
                &mut word_has_sep,
                &mut word_has_internal_upper,
                &mut word_letter_idx,
                &mut other_units,
            );
            kana += 1;
        } else if c.is_alphanumeric() {
            in_word = true;
            if c.is_alphabetic() {
                word_has_letter = true;
                if word_letter_idx > 0 && c.is_uppercase() {
                    word_has_internal_upper = true;
                }
                word_letter_idx += 1;
            }
        } else if in_word
            && (c == '.' || c == '_' || c == '-')
            && i + 1 < chars.len()
            && chars[i + 1].is_alphanumeric()
        {
            word_has_sep = true;
        } else {
            flush_word(
                &mut in_word,
                &mut word_has_letter,
                &mut word_has_sep,
                &mut word_has_internal_upper,
                &mut word_letter_idx,
                &mut other_units,
            );
        }
    }
    flush_word(
        &mut in_word,
        &mut word_has_letter,
        &mut word_has_sep,
        &mut word_has_internal_upper,
        &mut word_letter_idx,
        &mut other_units,
    );

    if han == 0 {
        return false;
    }
    let chinese_units = han as f64 / 1.5;
    let non_chinese_units = other_units + hangul as f64 / 1.5 + kana as f64 * 0.7;
    chinese_units >= non_chinese_units
}

pub fn is_mostly_korean(text: &str) -> bool {
    let mut hangul = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0xAC00..=0xD7AF).contains(&u)
            || (0x1100..=0x11FF).contains(&u)
            || (0x3130..=0x318F).contains(&u)
        {
            hangul += 1;
        } else if c.is_alphabetic() {
            other += 1;
        }
    }
    hangul >= 2 && hangul >= other
}

pub fn is_mostly_cyrillic(text: &str) -> bool {
    let mut cyr = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x0400..=0x04FF).contains(&u) {
            cyr += 1;
        } else if c.is_alphabetic() {
            other += 1;
        }
    }
    cyr >= 2 && cyr >= other
}

pub fn is_mostly_arabic(text: &str) -> bool {
    let mut ar = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x0600..=0x06FF).contains(&u) || (0x0750..=0x077F).contains(&u) {
            ar += 1;
        } else if c.is_alphabetic() {
            other += 1;
        }
    }
    ar >= 2 && ar >= other
}

pub fn is_mostly_thai(text: &str) -> bool {
    let mut th = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x0E00..=0x0E7F).contains(&u) {
            th += 1;
        } else if c.is_alphabetic() {
            other += 1;
        }
    }
    th >= 2 && th >= other
}

pub fn is_mostly_vietnamese(text: &str) -> bool {
    let mut vi = 0usize;
    let mut latin = 0usize;
    for c in text.chars() {
        let u = c as u32;
        if (0x1EA0..=0x1EF9).contains(&u) || "ăâđêôơưĂÂĐÊÔƠƯ".contains(c) {
            vi += 1;
            latin += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    vi >= 2 && latin > 0
}

pub fn is_mostly_english(text: &str) -> bool {
    if is_mostly_chinese(text)
        || is_mostly_japanese(text)
        || is_mostly_korean(text)
        || is_mostly_cyrillic(text)
        || is_mostly_arabic(text)
        || is_mostly_thai(text)
        || is_mostly_vietnamese(text)
    {
        return false;
    }
    let mut ascii_letters = 0usize;
    let mut non_ascii_letters = 0usize;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            ascii_letters += 1;
        } else if c.is_alphabetic() {
            non_ascii_letters += 1;
        }
    }
    ascii_letters >= 2 && ascii_letters * 100 >= (ascii_letters + non_ascii_letters) * 85
}

pub fn matches_language(source: &str, target: &str) -> bool {
    if source.trim().is_empty() || target.trim().is_empty() {
        return false;
    }
    match target {
        "简体中文" | "繁体中文" | "繁體中文" => {
            is_mostly_chinese(source) && !is_mostly_japanese(source)
        }
        "日语" | "日文" => is_mostly_japanese(source),
        "韩语" | "韩文" => is_mostly_korean(source),
        "英语" | "英文" => is_mostly_english(source),
        "俄语" => is_mostly_cyrillic(source),
        "阿拉伯语" => is_mostly_arabic(source),
        "泰语" => is_mostly_thai(source),
        "越南语" => is_mostly_vietnamese(source),
        _ => false,
    }
}

/// 按文本字符特征自动推断朗读语种代码（用于「朗读原文」匹配对应音色）
pub fn detect_tts_lang_code(text: &str) -> &'static str {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "en";
    }
    if is_mostly_japanese(trimmed) {
        return "ja";
    }
    if is_mostly_korean(trimmed) {
        return "ko";
    }
    if is_mostly_chinese(trimmed) {
        return "zh";
    }
    if is_mostly_cyrillic(trimmed) {
        return "ru";
    }
    if is_mostly_arabic(trimmed) {
        return "ar";
    }
    if is_mostly_thai(trimmed) {
        return "th";
    }
    if is_mostly_vietnamese(trimmed) {
        return "vi";
    }

    // 单字/极短文本兜底与常见拉丁系语种特征识别
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut han = 0usize;
    let mut cyr = 0usize;
    let mut ar = 0usize;
    let mut th = 0usize;
    let mut de_mark = 0usize;
    let mut es_mark = 0usize;
    let mut pt_mark = 0usize;
    let mut fr_mark = 0usize;
    let mut it_mark = 0usize;
    for c in trimmed.chars() {
        let u = c as u32;
        if (0x3040..=0x30FF).contains(&u) || (0x31F0..=0x31FF).contains(&u) {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&u)
            || (0x1100..=0x11FF).contains(&u)
            || (0x3130..=0x318F).contains(&u)
        {
            hangul += 1;
        } else if (0x4E00..=0x9FFF).contains(&u) || (0x3400..=0x4DBF).contains(&u) {
            han += 1;
        } else if (0x0400..=0x04FF).contains(&u) {
            cyr += 1;
        } else if (0x0600..=0x06FF).contains(&u) || (0x0750..=0x077F).contains(&u) {
            ar += 1;
        } else if (0x0E00..=0x0E7F).contains(&u) {
            th += 1;
        } else if "ßäöüÄÖÜ".contains(c) {
            de_mark += 1;
        } else if "ñÑ¿¡".contains(c) {
            es_mark += 1;
        } else if "ãõÃÕ".contains(c) {
            pt_mark += 1;
        } else if "çÇœŒêîôûÊÎÔÛèàùÈÀÙéÉëïü".contains(c) {
            fr_mark += 1;
        } else if "ìòÌÒ".contains(c) {
            it_mark += 1;
        }
    }
    if kana > 0 {
        return "ja";
    }
    if hangul > 0 {
        return "ko";
    }
    if han > 0 {
        return "zh";
    }
    if cyr > 0 {
        return "ru";
    }
    if ar > 0 {
        return "ar";
    }
    if th > 0 {
        return "th";
    }
    if de_mark > 0 && de_mark >= fr_mark {
        return "de";
    }
    if es_mark > 0 {
        return "es";
    }
    if pt_mark > 0 {
        return "pt";
    }
    if fr_mark > 0 {
        return "fr";
    }
    if it_mark > 0 {
        return "it";
    }
    "en"
}

pub fn resolve_target(source: &str, cfg: &AppConfig, override_target: Option<&str>) -> String {
    if let Some(ov) = override_target.map(str::trim).filter(|s| !s.is_empty()) {
        return ov.to_string();
    }
    if !cfg.auto_direction {
        return cfg.target_language.clone();
    }
    let secondary = cfg.secondary_target_language.trim();
    if secondary.is_empty() || secondary == cfg.target_language {
        return cfg.target_language.clone();
    }
    if matches_language(source, &cfg.target_language) {
        secondary.to_string()
    } else {
        cfg.target_language.clone()
    }
}

// ==================== 文本后处理（/n 修复、去套话、智能合并换行、重复熔断） ====================

/// 清理小模型偶发的前缀套话（大小写不敏感，覆盖中英文常见 LLM 开场白）
pub fn strip_preamble(text: &str) -> String {
    let mut cur = text.trim();
    const PREFIXES: [&str; 22] = [
        "sure, here is the translation:",
        "here is the translation:",
        "here's the translation:",
        "the translation is:",
        "translated text:",
        "translation:",
        "output:",
        "result:",
        "好的，以下是翻译：",
        "好的，以下是翻译:",
        "好的，翻译如下：",
        "好的，翻译如下:",
        "以下是翻译结果：",
        "以下是翻译结果:",
        "以下是翻译：",
        "以下是翻译:",
        "翻译结果：",
        "翻译结果:",
        "翻译如下：",
        "翻译如下:",
        "译文：",
        "译文:",
    ];
    const SHORT_ZH: [&str; 2] = ["翻译：", "翻译:"];

    let mut changed = true;
    while changed {
        changed = false;
        let lower = cur.to_ascii_lowercase();
        for p in PREFIXES.iter().chain(SHORT_ZH.iter()) {
            if lower.starts_with(p) {
                cur = cur[p.len()..].trim_start();
                changed = true;
                break;
            }
        }
    }
    cur.to_string()
}

/// 智能合并 PDF/文档划词产生的多余单行换行，保留双换行段落、句尾标点和列表项
pub fn smart_join_lines(text: &str) -> String {
    let norm = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = norm.split('\n').collect();
    if lines.len() <= 1 {
        return norm;
    }

    let mut out = String::with_capacity(norm.len());
    for (idx, line) in lines.iter().enumerate() {
        let cur = line.trim();
        if idx == 0 {
            out.push_str(cur);
            continue;
        }
        let prev = lines[idx - 1].trim();
        if cur.is_empty() || prev.is_empty() {
            out.push('\n');
            out.push_str(cur);
            continue;
        }
        // 列表项或句末标点不合并（含英文句号 `.` 与省略号 `…`）
        let is_list = cur.starts_with("- ")
            || cur.starts_with("• ")
            || cur.starts_with("* ")
            || (cur.chars().next().is_some_and(|c| c.is_ascii_digit())
                && cur.contains(". "));
        let prev_ends_sentence = prev.chars().last().is_some_and(|c| {
            matches!(
                c,
                '.' | '…' | '。' | '！' | '？' | '!' | '?' | ';' | '；' | ':' | '：'
            )
        });
        if is_list || prev_ends_sentence {
            out.push('\n');
            out.push_str(cur);
            continue;
        }

        // 英文连字符断词合并
        if prev.ends_with('-') && cur.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            out.pop();
            out.push_str(cur);
        } else {
            let prev_last = prev.chars().last();
            let cur_first = cur.chars().next();
            let prev_needs_ascii_space = prev_last.is_some_and(|c| {
                c.is_ascii_alphanumeric() || matches!(c, ',' | ')' | ']' | '"' | '\'' | '%')
            });
            let cur_starts_ascii = cur_first
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '(' | '[' | '"' | '\''));
            if prev_needs_ascii_space && cur_starts_ascii {
                out.push(' ');
            }
            out.push_str(cur);
        }
    }
    out
}

/// 流式 `/n` -> `\n` 携带修复器：与原版 `PopupWindow.xaml.cs` 对齐（`/nt/n|/n(?![A-Za-z0-9_])`），
/// 暂存末尾最多 4 字符不完整前缀，避免把 `"yes/no"`、`"/news"`、`"and/not"` 等正常词误改为换行。
#[derive(Default)]
pub struct SlashNStreamFixer {
    carry: String,
}

impl SlashNStreamFixer {
    pub fn push(&mut self, piece: &str) -> String {
        if piece.is_empty() {
            return String::new();
        }
        let mut combined = std::mem::take(&mut self.carry);
        combined.push_str(piece);

        let hold = Self::trailing_hold(&combined);
        if hold > 0 {
            let split = combined.len() - hold;
            self.carry = combined[split..].to_string();
            Self::fix_literals(&combined[..split])
        } else {
            Self::fix_literals(&combined)
        }
    }

    pub fn finish(&mut self) -> Option<String> {
        if self.carry.is_empty() {
            None
        } else {
            let rem = std::mem::take(&mut self.carry);
            Some(Self::fix_literals(&rem))
        }
    }

    fn trailing_hold(s: &str) -> usize {
        if s.ends_with("/nt/n") {
            return 0;
        }
        for prefix in ["/nt/", "/nt", "/n", "/"] {
            if s.ends_with(prefix) {
                return prefix.len();
            }
        }
        0
    }

    fn fix_literals(s: &str) -> String {
        if !s.contains("/n") {
            return s.to_string();
        }
        let bytes = s.as_bytes();
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        while i < bytes.len() {
            if s[i..].starts_with("/nt/n") {
                out.push('\n');
                i += 5;
            } else if s[i..].starts_with("/n") {
                let next_is_ident = bytes
                    .get(i + 2)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
                if next_is_ident {
                    out.push_str("/n");
                } else {
                    out.push('\n');
                }
                i += 2;
            } else if let Some(ch) = s[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }
}

/// 流式 UTF-8 字节解码器：缓存 TCP chunk 末尾不完整的多字节 UTF-8 序列，
/// 防止中文/日韩文跨分片被 `from_utf8_lossy` 破坏成 U+FFFD。
#[derive(Default)]
pub struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0
                        && let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(prefix);
                        }
                    if let Some(bad_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        self.pending.drain(..valid_up_to + bad_len);
                    } else {
                        self.pending.drain(..valid_up_to);
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            String::new()
        } else {
            let rem = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            rem
        }
    }
}

/// 流式重复熔断器：检测到结尾 12–96 字符连续重复 3 次即熔断停止生成
#[derive(Default)]
pub struct RepetitionGuard {
    last_len: usize,
    chars: Vec<char>,
}

impl RepetitionGuard {
    const MIN_PERIOD: usize = 12;
    const MAX_PERIOD: usize = 96;
    const REPEATS: usize = 3;

    pub fn push_and_should_stop(&mut self, piece: &str) -> bool {
        self.chars.extend(piece.chars());
        let len = self.chars.len();
        if len < Self::MIN_PERIOD * Self::REPEATS {
            return false;
        }
        if len - self.last_len < 8 {
            return false;
        }
        self.last_len = len;

        let max_p = Self::MAX_PERIOD.min(len / Self::REPEATS);
        for period in Self::MIN_PERIOD..=max_p {
            let last = len - period;
            let prev = last - period;
            let prev2 = prev - period;
            if self.chars[prev2..prev] == self.chars[prev..last]
                && self.chars[prev..last] == self.chars[last..len]
            {
                return true;
            }
        }
        false
    }
}

/// 流式 `<think>...</think>` 思维链过滤器：防止思考标签跨 SSE 分片泄露到译文输出
#[derive(Default)]
pub struct StreamThinkFilter {
    in_think: bool,
    carry: String,
    trim_leading_after_think: bool,
}

impl StreamThinkFilter {
    pub fn push(&mut self, piece: &str) -> String {
        if piece.is_empty() {
            return String::new();
        }
        let mut buf = std::mem::take(&mut self.carry);
        buf.push_str(piece);
        let mut out = String::new();

        loop {
            if self.in_think {
                let lower = buf.to_ascii_lowercase();
                if let Some(end) = lower.find("</think>") {
                    buf.drain(..end + "</think>".len());
                    self.in_think = false;
                    self.trim_leading_after_think = true;
                } else {
                    // 仅保留末尾最多 7 字节以匹配跨分片的 "</think>"
                    let keep = buf.len().min(7);
                    let mut split = buf.len() - keep;
                    while split < buf.len() && !buf.is_char_boundary(split) {
                        split += 1;
                    }
                    self.carry = buf[split..].to_string();
                    break;
                }
            } else {
                let lower = buf.to_ascii_lowercase();
                if let Some(start) = lower.find("<think>") {
                    let before = &buf[..start];
                    self.emit_clean(before, &mut out);
                    buf.drain(..start + "<think>".len());
                    self.in_think = true;
                } else {
                    let hold = Self::trailing_open_hold(&lower);
                    let split = buf.len() - hold;
                    self.emit_clean(&buf[..split], &mut out);
                    self.carry = buf[split..].to_string();
                    break;
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        if self.in_think || self.carry.is_empty() {
            self.carry.clear();
            return None;
        }
        let rem = std::mem::take(&mut self.carry);
        let mut out = String::new();
        self.emit_clean(&rem, &mut out);
        if out.is_empty() { None } else { Some(out) }
    }

    fn emit_clean(&mut self, s: &str, out: &mut String) {
        if s.is_empty() {
            return;
        }
        if self.trim_leading_after_think {
            let trimmed = s.trim_start_matches(['\r', '\n', ' ', '\t']);
            if !trimmed.is_empty() {
                self.trim_leading_after_think = false;
                out.push_str(trimmed);
            }
        } else {
            out.push_str(s);
        }
    }

    fn trailing_open_hold(lower: &str) -> usize {
        for p in ["<think", "<thin", "<thi", "<th", "<t", "<"] {
            if lower.ends_with(p) {
                return p.len();
            }
        }
        0
    }
}

pub fn strip_complete_think_blocks(raw: &str) -> String {
    let mut s = raw.to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let Some(start) = lower.find("<think>") else {
            break;
        };
        if let Some(rel_end) = lower[start..].find("</think>") {
            let end = start + rel_end + "</think>".len();
            s.replace_range(start..end, "");
        } else {
            break;
        }
    }
    s
}

/// 清理所有 `<think>...</think>` 以及流结束时仍未闭合的 `<think>...` 尾部
pub fn strip_think_including_unclosed(raw: &str) -> String {
    let mut s = strip_complete_think_blocks(raw);
    let lower = s.to_ascii_lowercase();
    if let Some(open) = lower.find("<think>") {
        s.truncate(open);
    }
    s
}

pub fn has_unclosed_think(text: &str) -> bool {
    let lo = text.to_ascii_lowercase();
    if let Some(open) = lo.rfind("<think>") {
        !lo[open..].contains("</think>")
    } else {
        false
    }
}

pub fn clean_vision_segment(raw: &str) -> String {
    let mut s = strip_think_including_unclosed(raw);
    let trimmed = s.trim();
    if trimmed.starts_with("```") {
        let lines: Vec<&str> = trimmed.lines().collect();
        if lines.len() >= 2 && lines.last().is_some_and(|l| l.trim() == "```") {
            s = lines[1..lines.len() - 1].join("\n");
        }
    }
    s.trim().to_string()
}

fn trim_trailing_tgt_marker_prefix(s: &str) -> &str {
    let upper = s.to_ascii_uppercase();
    for p in ["[TGT", "[TG", "[T", "["] {
        if upper.ends_with(p) {
            return &s[..s.len() - p.len()];
        }
    }
    s
}

// ==================== 翻译主入口（本地 / 在线 / 视觉直译） ====================

#[derive(Clone, Debug)]
pub enum TranslateEvent {
    Queued,
    Started,
    SourceProgress(String),
    SourceComplete(String),
    Chunk(String),
    Done,
    Error(String),
}

pub async fn run_translate(
    text: String,
    cfg: AppConfig,
    local_base_url: String,
    target: String,
    mode: String,
    allow_word_dict: bool,
    tx: mpsc::UnboundedSender<TranslateEvent>,
) {
    let res = if cfg.engine.eq_ignore_ascii_case("api") {
        match cfg.api_type.to_ascii_lowercase().as_str() {
            "baidu" => translate_baidu(&text, &target, &cfg)
                .await
                .map(|s| {
                    let _ = tx.send(TranslateEvent::Chunk(s));
                }),
            "youdao" => translate_youdao(&text, &target, &cfg)
                .await
                .map(|s| {
                    let _ = tx.send(TranslateEvent::Chunk(s));
                }),
            "google" => translate_google(&text, &target).await.map(|s| {
                let _ = tx.send(TranslateEvent::Chunk(s));
            }),
            _ => stream_openai(&text, &target, &cfg, &mode, allow_word_dict, &tx).await,
        }
    } else {
        stream_llama(
            &text,
            &target,
            &local_base_url,
            &mode,
            allow_word_dict,
            Some(cfg.active_local_model_name()),
            &tx,
        )
        .await
    };

    match res {
        Ok(()) => {
            let _ = tx.send(TranslateEvent::Done);
        }
        Err(e) => {
            let _ = tx.send(TranslateEvent::Error(e));
        }
    }
}

async fn stream_llama(
    text: &str,
    target: &str,
    base_url: &str,
    mode: &str,
    allow_word_dict: bool,
    model_name: Option<&str>,
    tx: &mpsc::UnboundedSender<TranslateEvent>,
) -> Result<(), String> {
    let messages = build_messages(text, target, mode, allow_word_dict, model_name);
    let profile = get_sampling_profile(model_name, mode, false);
    let payload = json!({
        "messages": messages,
        "stream": true,
        "cache_prompt": true,
        "n_predict": 1536,
        "temperature": profile.temperature,
        "top_p": profile.top_p,
        "top_k": profile.top_k,
        "repeat_penalty": profile.repeat_penalty,
        "chat_template_kwargs": { "enable_thinking": !profile.disable_thinking }
    });
    let url = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    // 重复熔断与 build_messages 保持同口径：仅对普通翻译模式开启，单英文词典/润色/解释关闭
    let detect_rep = should_detect_repetition(text, mode, allow_word_dict);
    post_sse_stream(&url, &payload, None, detect_rep, true, tx).await
}

/// 构造 OpenAI 兼容 `/chat/completions` 接口 URL：正确将路径段插入到 `?query` 之前，已包含则不重复拼接
fn build_openai_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim();
    let (before_frag, frag) = match trimmed.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (trimmed, None),
    };
    let (path_part, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p.trim_end_matches('/'), Some(q)),
        None => (before_frag.trim_end_matches('/'), None),
    };
    let mut out = if path_part.to_ascii_lowercase().ends_with("/chat/completions") {
        path_part.to_string()
    } else {
        format!("{path_part}/chat/completions")
    };
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = frag {
        out.push('#');
        out.push_str(f);
    }
    out
}

async fn stream_openai(
    text: &str,
    target: &str,
    cfg: &AppConfig,
    mode: &str,
    allow_word_dict: bool,
    tx: &mpsc::UnboundedSender<TranslateEvent>,
) -> Result<(), String> {
    if cfg.api_base_url.trim().is_empty() {
        return Err("还没配置在线接口地址。打开设置，填写 Base URL、密钥和模型名。".into());
    }
    let url = build_openai_completions_url(&cfg.api_base_url);
    let base_lo = cfg.api_base_url.trim().to_ascii_lowercase();
    let model_lo = cfg.api_model.trim().to_ascii_lowercase();
    let api_temp = if mode.eq_ignore_ascii_case("translate") {
        0.3
    } else {
        0.25
    };
    let mut payload = json!({
        "model": cfg.api_model,
        "messages": [{ "role": "user", "content": build_prompt(text, target, mode, allow_word_dict) }],
        "stream": true,
        "temperature": api_temp,
        "max_tokens": 2048
    });
    if let Some(obj) = payload.as_object_mut() {
        if base_lo.contains("bigmodel.cn") {
            obj.insert("thinking".into(), json!({ "type": "disabled" }));
        } else if base_lo.contains("dashscope.aliyuncs.com")
            || base_lo.contains("siliconflow")
            || (model_lo.contains("qwen3")
                && !base_lo.contains("openai.com")
                && !base_lo.contains("deepseek.com"))
        {
            obj.insert("enable_thinking".into(), json!(false));
        }
    }
    let key = if cfg.api_key.trim().is_empty() {
        None
    } else {
        Some(cfg.api_key.trim())
    };
    post_sse_stream(&url, &payload, key, false, true, tx).await
}

/// 视觉一体模型流式识图直译：
/// - HunyuanOCR 走两阶段（先视觉提字 → `resolve_target` → 翻译），兼容 `SecondaryTargetLanguage`
/// - 通用视觉模型走 `[SRC]/[TGT]` 协议 + 动态反向目标语 + `<think>` 与尾标记过滤（§6.17）
pub async fn run_vision_translate(
    image_data_url: String,
    cfg: AppConfig,
    local_base_url: String,
    tx: mpsc::UnboundedSender<TranslateEvent>,
) {
    if tx.is_closed() {
        return;
    }
    let model_name = Some(cfg.active_local_model_name());
    let url = format!("{}/v1/chat/completions", local_base_url.trim_end_matches('/'));

    // 分支 A：HunyuanOCR 专用两阶段管线（视觉提字 → 自动判语种/反向目标语 → 翻译）
    if is_hunyuan_ocr_model(model_name) {
        let profile = get_sampling_profile(model_name, "translate", true);
        let ocr_payload = json!({
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "image_url", "image_url": { "url": image_data_url } },
                        { "type": "text", "text": "Extract all visible text from this image verbatim in natural reading order. Output ONLY the extracted text." }
                    ]
                }
            ],
            "stream": true,
            "cache_prompt": true,
            "n_predict": 1536,
            "temperature": profile.temperature,
            "top_p": profile.top_p,
            "top_k": profile.top_k,
            "repeat_penalty": profile.repeat_penalty
        });
        let (ocr_tx, mut ocr_rx) = mpsc::unbounded_channel();
        let url_ocr = url.clone();
        let ocr_stream = async move {
            let res = post_sse_stream(&url_ocr, &ocr_payload, None, false, true, &ocr_tx).await;
            drop(ocr_tx);
            res
        };
        let mut extracted = String::new();
        let ocr_collect = async {
            loop {
                let next_ev = tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    ev = ocr_rx.recv() => ev,
                };
                let Some(ev) = next_ev else {
                    break;
                };
                if let TranslateEvent::Chunk(piece) = ev {
                    extracted.push_str(&piece);
                    let cleaned = clean_vision_segment(&extracted);
                    if !cleaned.is_empty()
                        && tx.send(TranslateEvent::SourceProgress(cleaned)).is_err()
                    {
                        break;
                    }
                }
            }
            drop(ocr_rx);
        };
        let (ocr_res, ()) = tokio::join!(ocr_stream, ocr_collect);
        if tx.is_closed() {
            return;
        }
        if let Err(e) = ocr_res {
            let _ = tx.send(TranslateEvent::Error(e));
            return;
        }
        let src = clean_vision_segment(&extracted);
        if tx.send(TranslateEvent::SourceComplete(src.clone())).is_err() {
            return;
        }
        if src.is_empty() {
            let _ = tx.send(TranslateEvent::Error("视觉模型未识别到任何文字".into()));
            return;
        }
        let target = resolve_target(&src, &cfg, None);
        match stream_llama(&src, &target, &local_base_url, "translate", false, model_name, &tx).await
        {
            Ok(()) => {
                let _ = tx.send(TranslateEvent::Done);
            }
            Err(e) => {
                let _ = tx.send(TranslateEvent::Error(e));
            }
        }
        return;
    }

    // 分支 B：通用视觉一体模型（Qwen3-VL / Qwen3.5 / Gemma3 等），动态尊重 SecondaryTargetLanguage
    let primary_lang = map_language_en(&cfg.target_language);
    let secondary_raw = cfg.secondary_target_language.trim();
    let target_rule = if cfg.auto_direction
        && !secondary_raw.is_empty()
        && secondary_raw != cfg.target_language
    {
        let secondary_lang = map_language_en(secondary_raw);
        format!(
            "Translation direction (STRICT): Check the main language of [SRC]. If [SRC] is already {primary_lang}, you MUST translate it into natural {secondary_lang}. Otherwise, you MUST translate it into natural {primary_lang}. Never leave [TGT] untranslated when a different target language applies."
        )
    } else {
        format!("Translation direction (STRICT): Translate all extracted text into natural {primary_lang}.")
    };

    let profile = get_sampling_profile(model_name, "translate", true);
    let messages = vec![
        json!({
            "role": "system",
            "content": format!(
                "You are an accurate OCR and translation assistant.\n\
                 Step 1 — Under [SRC], transcribe ALL visible text in the image verbatim in natural reading order.\n\
                 Step 2 — Under [TGT], output ONLY the translation. Never repeat the untranslated source text when a different target language applies.\n\
                 {target_rule}\n\
                 Output EXACTLY in this format with no markdown fences, notes, or explanations:\n\
                 [SRC]\n<transcribed text>\n[TGT]\n<translated text>"
            )
        }),
        json!({
            "role": "user",
            "content": [
                { "type": "image_url", "image_url": { "url": image_data_url } },
                { "type": "text", "text": "Read all visible text from this image under [SRC], then write ONLY its translation under [TGT] following the strict translation direction rule." }
            ]
        }),
    ];

    let payload = json!({
        "messages": messages,
        "stream": true,
        "cache_prompt": true,
        "n_predict": 1536,
        "temperature": profile.temperature,
        "top_p": profile.top_p,
        "top_k": profile.top_k,
        "repeat_penalty": profile.repeat_penalty,
        "chat_template_kwargs": { "enable_thinking": !profile.disable_thinking }
    });

    let (raw_tx, mut raw_rx) = mpsc::unbounded_channel();
    let stream_fut = async move {
        let res = post_sse_stream(&url, &payload, None, true, false, &raw_tx).await;
        // 必须在 stream_fut 结束时立即 drop(raw_tx)，确保 parse_fut 的 raw_rx.recv() 正常退出不死锁
        drop(raw_tx);
        res
    };

    let parse_fut = async {
        let mut buffer = String::new();
        let mut in_target = false;
        let mut src_done = false;
        let mut emitted_tgt = false;
        let mut tgt_think = StreamThinkFilter::default();

        loop {
            let next_ev = tokio::select! {
                biased;
                _ = tx.closed() => {
                    drop(raw_rx);
                    return;
                }
                ev = raw_rx.recv() => ev,
            };
            let Some(ev) = next_ev else {
                break;
            };
            let TranslateEvent::Chunk(piece) = ev else {
                continue;
            };
            if in_target {
                let clean_piece = tgt_think.push(&piece);
                if !clean_piece.is_empty() {
                    emitted_tgt = true;
                    if tx.send(TranslateEvent::Chunk(clean_piece)).is_err() {
                        drop(raw_rx);
                        return;
                    }
                }
                continue;
            }
            buffer.push_str(&piece);
            let cleaned = strip_complete_think_blocks(&buffer);
            if has_unclosed_think(&cleaned) {
                continue;
            }
            if let Some(tgt_idx) = cleaned.to_ascii_uppercase().find(VISION_TGT_MARKER) {
                let before = &cleaned[..tgt_idx];
                let after = &cleaned[tgt_idx + VISION_TGT_MARKER.len()..];
                let raw_src = if let Some(si) = before.to_ascii_uppercase().find(VISION_SRC_MARKER) {
                    &before[si + VISION_SRC_MARKER.len()..]
                } else {
                    before
                };
                let src = clean_vision_segment(raw_src);
                src_done = true;
                if tx.send(TranslateEvent::SourceComplete(src)).is_err() {
                    drop(raw_rx);
                    return;
                }
                in_target = true;
                let lead = tgt_think.push(after.trim_start());
                if !lead.is_empty() {
                    emitted_tgt = true;
                    if tx.send(TranslateEvent::Chunk(lead)).is_err() {
                        drop(raw_rx);
                        return;
                    }
                }
                buffer.clear();
            } else if let Some(si) = cleaned.to_ascii_uppercase().find(VISION_SRC_MARKER) {
                let body = trim_trailing_tgt_marker_prefix(&cleaned[si + VISION_SRC_MARKER.len()..]);
                let partial = clean_vision_segment(body);
                if !partial.is_empty()
                    && tx.send(TranslateEvent::SourceProgress(partial)).is_err()
                {
                    drop(raw_rx);
                    return;
                }
            }
        }

        if tx.is_closed() {
            return;
        }
        if in_target {
            if let Some(rem) = tgt_think.finish() {
                let _ = tx.send(TranslateEvent::Chunk(rem));
            }
        } else if !buffer.trim().is_empty() {
            let fallback = clean_vision_segment(&buffer);
            if !src_done {
                let _ = tx.send(TranslateEvent::SourceComplete(String::new()));
            }
            if !fallback.is_empty() && !emitted_tgt {
                let _ = tx.send(TranslateEvent::Chunk(fallback));
            }
        }
    };

    let (res, ()) = tokio::join!(stream_fut, parse_fut);
    if tx.is_closed() {
        return;
    }
    match res {
        Ok(()) => {
            let _ = tx.send(TranslateEvent::Done);
        }
        Err(e) => {
            let _ = tx.send(TranslateEvent::Error(e));
        }
    }
}

enum SseFrameAction {
    Continue,
    Done,
    Stop,
}

fn handle_sse_data_frame(
    data: &str,
    think_filter: &mut Option<StreamThinkFilter>,
    fixer: &mut SlashNStreamFixer,
    guard: &mut Option<RepetitionGuard>,
    tx: &mpsc::UnboundedSender<TranslateEvent>,
) -> Result<SseFrameAction, String> {
    if tx.is_closed() {
        return Ok(SseFrameAction::Stop);
    }
    if data == "[DONE]" {
        if let Some(rem_t) = think_filter.as_mut().and_then(|f| f.finish()) {
            let fixed = fixer.push(&rem_t);
            if !fixed.is_empty() {
                let _ = tx.send(TranslateEvent::Chunk(fixed));
            }
        }
        if let Some(rem) = fixer.finish() {
            let _ = tx.send(TranslateEvent::Chunk(rem));
        }
        return Ok(SseFrameAction::Done);
    }
    let Ok(doc) = serde_json::from_str::<Value>(data) else {
        return Ok(SseFrameAction::Continue);
    };
    if let Some(err) = doc.get("error").filter(|v| !v.is_null()) {
        return Err(format!("服务端错误：{err}"));
    }
    if let Some(piece) = doc
        .pointer("/choices/0/delta/content")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        let filtered = if let Some(tf) = think_filter.as_mut() {
            tf.push(piece)
        } else {
            piece.to_string()
        };
        if filtered.is_empty() {
            return Ok(if tx.is_closed() {
                SseFrameAction::Stop
            } else {
                SseFrameAction::Continue
            });
        }
        let fixed = fixer.push(&filtered);
        if !fixed.is_empty() {
            let stop = guard
                .as_mut()
                .is_some_and(|g| g.push_and_should_stop(&fixed));
            if tx.send(TranslateEvent::Chunk(fixed)).is_err() || stop {
                return Ok(SseFrameAction::Stop);
            }
        }
    }
    Ok(if tx.is_closed() {
        SseFrameAction::Stop
    } else {
        SseFrameAction::Continue
    })
}

async fn post_sse_stream(
    url: &str,
    payload: &Value,
    api_key: Option<&str>,
    detect_repetition: bool,
    strip_think: bool,
    tx: &mpsc::UnboundedSender<TranslateEvent>,
) -> Result<(), String> {
    if tx.is_closed() {
        return Ok(());
    }
    let mut req = http_client().post(url).json(payload);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }

    let resp = tokio::select! {
        biased;
        _ = tx.closed() => return Ok(()),
        r = req.send() => r.map_err(|e| format!("请求失败：{e}"))?,
    };
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let brief: String = body.chars().take(240).collect();
        return Err(format!("接口返回 {status}：{brief}"));
    }

    let mut stream = resp.bytes_stream();
    let mut utf8_dec = Utf8StreamDecoder::default();
    let mut line_buf = String::new();
    let mut think_filter = strip_think.then(StreamThinkFilter::default);
    let mut fixer = SlashNStreamFixer::default();
    let mut guard = detect_repetition.then(RepetitionGuard::default);
    let mut saw_sse_data = false;
    let mut raw_non_sse = String::new();

    loop {
        if tx.is_closed() {
            return Ok(());
        }
        let next_chunk = tokio::select! {
            biased;
            _ = tx.closed() => return Ok(()),
            c = stream.next() => c,
        };
        let Some(chunk_res) = next_chunk else {
            break;
        };
        let bytes = chunk_res.map_err(|e| format!("读取流失败：{e}"))?;
        let text = utf8_dec.push(&bytes);
        line_buf.push_str(&text);

        while let Some(pos) = line_buf.find('\n') {
            let line = line_buf[..pos].trim().to_string();
            line_buf.drain(..=pos);

            if line.is_empty() {
                continue;
            }
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                if !saw_sse_data && raw_non_sse.len() < 16 * 1024 {
                    raw_non_sse.push_str(&line);
                    raw_non_sse.push('\n');
                }
                continue;
            };
            saw_sse_data = true;
            match handle_sse_data_frame(data, &mut think_filter, &mut fixer, &mut guard, tx)? {
                SseFrameAction::Continue => {}
                SseFrameAction::Done | SseFrameAction::Stop => return Ok(()),
            }
        }
    }

    if tx.is_closed() {
        return Ok(());
    }
    let tail = utf8_dec.finish();
    if !tail.is_empty() {
        line_buf.push_str(&tail);
    }
    let last_line = line_buf.trim();
    if let Some(data) = last_line.strip_prefix("data:").map(str::trim) {
        saw_sse_data = true;
        match handle_sse_data_frame(data, &mut think_filter, &mut fixer, &mut guard, tx)? {
            SseFrameAction::Continue => {}
            SseFrameAction::Done | SseFrameAction::Stop => return Ok(()),
        }
    } else if !last_line.is_empty() && !saw_sse_data && raw_non_sse.len() < 16 * 1024 {
        raw_non_sse.push_str(last_line);
    }

    // 兜底：部分代理在 HTTP 200 下返回非 SSE 纯 JSON 错误体（或非流式响应），绝不静默吞掉
    if !saw_sse_data {
        let raw_trimmed = raw_non_sse.trim();
        if !raw_trimmed.is_empty()
            && let Ok(doc) = serde_json::from_str::<Value>(raw_trimmed)
        {
            if let Some(err) = doc.get("error").filter(|v| !v.is_null()) {
                return Err(format!("服务端错误：{err}"));
            }
            if let Some(piece) = doc
                .pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                let filtered = if let Some(tf) = think_filter.as_mut() {
                    tf.push(piece)
                } else {
                    piece.to_string()
                };
                if !filtered.is_empty() {
                    let fixed = fixer.push(&filtered);
                    if !fixed.is_empty() {
                        let _ = tx.send(TranslateEvent::Chunk(fixed));
                    }
                }
            } else if doc.is_object() {
                let brief: String = raw_trimmed.chars().take(240).collect();
                return Err(format!("服务端返回异常响应：{brief}"));
            }
        }
    }

    if let Some(rem_t) = think_filter.as_mut().and_then(|f| f.finish()) {
        let fixed = fixer.push(&rem_t);
        if !fixed.is_empty() {
            let _ = tx.send(TranslateEvent::Chunk(fixed));
        }
    }
    if let Some(rem) = fixer.finish() {
        let _ = tx.send(TranslateEvent::Chunk(rem));
    }
    Ok(())
}

// ==================== 在线接口：百度 / 有道 / 谷歌 ====================

pub fn baidu_sign(app_id: &str, text: &str, salt: &str, secret: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(format!("{app_id}{text}{salt}{secret}").as_bytes());
    hex_lower(&hasher.finalize())
}

pub fn youdao_truncate_input(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 20 {
        text.to_string()
    } else {
        let head: String = chars[..10].iter().collect();
        let tail: String = chars[chars.len() - 10..].iter().collect();
        format!("{head}{}{tail}", chars.len())
    }
}

pub fn youdao_sign(app_key: &str, text: &str, salt: &str, curtime: &str, secret: &str) -> String {
    let input = youdao_truncate_input(text);
    let mut hasher = Sha256::new();
    hasher.update(format!("{app_key}{input}{salt}{curtime}{secret}").as_bytes());
    hex_lower(&hasher.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

async fn translate_baidu(text: &str, target: &str, cfg: &AppConfig) -> Result<String, String> {
    let raw = cfg.api_key.trim();
    let Some((app_id, secret)) = raw.split_once(':') else {
        return Err("百度翻译需要把密钥填成「appid:密钥」的格式".into());
    };
    let (app_id, secret) = (app_id.trim(), secret.trim());
    if app_id.is_empty() || secret.is_empty() {
        return Err("百度翻译需要把密钥填成「appid:密钥」的格式".into());
    }
    let salt = format!(
        "{}",
        100_000 + (Uuid::new_v4().as_u128() % 900_000)
    );
    let sign = baidu_sign(app_id, text, &salt, secret);
    let to = match target {
        "简体中文" => "zh",
        "繁体中文" => "cht",
        "英语" => "en",
        "日语" => "jp",
        "韩语" => "kor",
        "法语" => "fra",
        "德语" => "de",
        "西班牙语" => "spa",
        "俄语" => "ru",
        "葡萄牙语" => "pt",
        "意大利语" => "it",
        "阿拉伯语" => "ara",
        "泰语" => "th",
        "越南语" => "vie",
        _ => "zh",
    };

    let resp = http_client()
        .post("https://fanyi-api.baidu.com/api/trans/vip/translate")
        .timeout(Duration::from_secs(20))
        .form(&[
            ("q", text),
            ("from", "auto"),
            ("to", to),
            ("appid", app_id),
            ("salt", salt.as_str()),
            ("sign", sign.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("百度翻译请求失败：{e}"))?;

    if !resp.status().is_success() {
        return Err(format!("百度翻译返回 HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| format!("解析响应失败：{e}"))?;
    if let Some(code) = doc.get("error_code") {
        let msg = doc.get("error_msg").and_then(|v| v.as_str()).unwrap_or("");
        return Err(format!("百度翻译返回错误 {code}：{msg}"));
    }
    let arr = doc
        .get("trans_result")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "百度翻译没有返回译文".to_string())?;
    let out: String = arr
        .iter()
        .filter_map(|item| item.get("dst").and_then(|v| v.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if out.is_empty() {
        Err("百度翻译返回了空译文".into())
    } else {
        Ok(out)
    }
}

async fn translate_youdao(text: &str, target: &str, cfg: &AppConfig) -> Result<String, String> {
    let raw = cfg.api_key.trim();
    let Some((app_key, secret)) = raw.split_once(':') else {
        return Err("有道翻译需要把密钥填成「appKey:appSecret」的格式".into());
    };
    let (app_key, secret) = (app_key.trim(), secret.trim());
    if app_key.is_empty() || secret.is_empty() {
        return Err("有道翻译需要把密钥填成「appKey:appSecret」的格式".into());
    }
    let salt = Uuid::new_v4().to_string();
    let curtime = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|_| "0".into());
    let sign = youdao_sign(app_key, text, &salt, &curtime, secret);
    let to = match target {
        "简体中文" => "zh-CHS",
        "繁体中文" => "zh-CHT",
        "英语" => "en",
        "日语" => "ja",
        "韩语" => "ko",
        "法语" => "fr",
        "德语" => "de",
        "西班牙语" => "es",
        "俄语" => "ru",
        "葡萄牙语" => "pt",
        "意大利语" => "it",
        "阿拉伯语" => "ar",
        "泰语" => "th",
        "越南语" => "vi",
        _ => "zh-CHS",
    };

    let resp = http_client()
        .post("https://openapi.youdao.com/api")
        .timeout(Duration::from_secs(20))
        .form(&[
            ("q", text),
            ("from", "auto"),
            ("to", to),
            ("appKey", app_key),
            ("salt", salt.as_str()),
            ("sign", sign.as_str()),
            ("signType", "v3"),
            ("curtime", curtime.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("有道翻译请求失败：{e}"))?;

    if !resp.status().is_success() {
        return Err(format!("有道翻译返回 HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| format!("解析响应失败：{e}"))?;
    let code = doc.get("errorCode").and_then(|v| v.as_str()).unwrap_or("");
    if code != "0" {
        let hint = match code {
            "108" => "（appKey 无效）",
            "202" => "（签名校验失败，检查 appSecret）",
            "206" => "（时间戳无效，检查系统时间）",
            "401" => "（账户余额不足）",
            "411" => "（访问频率受限）",
            _ => "",
        };
        return Err(format!("有道翻译返回错误码 {code}{hint}"));
    }
    let arr = doc
        .get("translation")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "有道翻译没有返回译文".to_string())?;
    let out = arr
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if out.is_empty() {
        Err("有道翻译没有返回译文".into())
    } else {
        Ok(out)
    }
}

fn build_google_translate_request(
    client: &reqwest::Client,
    endpoint: &str,
    text: &str,
    tl: &str,
) -> reqwest::RequestBuilder {
    // 改用 POST 表单发送 `q`，避免长中文经 URL 编码后超 GET URL 长度上限（HTTP 414）
    client
        .post(endpoint)
        .timeout(Duration::from_secs(20))
        .query(&[
            ("client", "gtx"),
            ("sl", "auto"),
            ("tl", tl),
            ("dt", "t"),
        ])
        .form(&[("q", text)])
}

async fn translate_google(text: &str, target: &str) -> Result<String, String> {
    let tl = match target {
        "简体中文" => "zh-CN",
        "繁体中文" | "繁體中文" => "zh-TW",
        "英语" | "英文" => "en",
        "日语" | "日文" => "ja",
        "韩语" | "韩文" => "ko",
        "法语" => "fr",
        "德语" => "de",
        "西班牙语" => "es",
        "俄语" => "ru",
        "葡萄牙语" => "pt",
        "意大利语" => "it",
        "阿拉伯语" => "ar",
        "泰语" => "th",
        "越南语" => "vi",
        _ => "zh-CN",
    };

    let resp = build_google_translate_request(
        http_client(),
        "https://translate.googleapis.com/translate_a/single",
        text,
        tl,
    )
    .send()
    .await
    .map_err(|e| format!("谷歌翻译请求失败：{e}"))?;

    if !resp.status().is_success() {
        return Err(format!("谷歌翻译返回 HTTP {}", resp.status().as_u16()));
    }
    let doc: Value = resp.json().await.map_err(|e| format!("谷歌翻译返回格式异常：{e}"))?;
    let segs = doc
        .get(0)
        .and_then(|v| v.as_array())
        .ok_or_else(|| "谷歌翻译返回格式异常".to_string())?;
    let mut out = String::new();
    for seg in segs {
        if let Some(piece) = seg.get(0).and_then(|v| v.as_str()) {
            out.push_str(piece);
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        Err("谷歌翻译返回了空译文".into())
    } else {
        Ok(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_detection_and_code_identifier_downweight() {
        // 含大量英文代码标识符的中文技术句子必须仍判定为中文
        assert!(is_mostly_chinese(
            "修复 RecognizeBitmapWithPolicyAsync 在 App.xaml.cs 中的超时问题"
        ));
        assert!(!is_mostly_chinese("This is a pure English sentence."));
        assert!(is_mostly_english("This is a pure English sentence."));
        assert!(is_mostly_japanese("これは日本語のテスト文章です。"));
        assert!(!is_mostly_chinese("これは日本語のテスト文章です。"));
        assert!(is_mostly_korean("안녕하세요 한국어 테스트입니다"));
        assert!(is_single_english_word("implementation"));
        assert!(is_single_english_word("well-known"));
        assert!(!is_single_english_word("two words"));
    }

    #[test]
    fn resolve_target_bidirectional_and_override() {
        let mut cfg = AppConfig {
            target_language: "简体中文".into(),
            secondary_target_language: "英语".into(),
            auto_direction: true,
            ..Default::default()
        };

        assert_eq!(resolve_target("Hello world", &cfg, None), "简体中文");
        assert_eq!(resolve_target("你好，世界", &cfg, None), "英语");
        assert_eq!(resolve_target("你好，世界", &cfg, Some("日语")), "日语");

        cfg.auto_direction = false;
        assert_eq!(resolve_target("你好，世界", &cfg, None), "简体中文");
    }

    #[test]
    fn slash_n_carry_and_repetition_guard_and_signatures() {
        let mut fixer = SlashNStreamFixer::default();
        assert_eq!(fixer.push("第一行/"), "第一行");
        assert_eq!(fixer.push("n第二行/n第三行"), "\n第二行\n第三行");
        assert_eq!(fixer.finish(), None);

        let mut guard = RepetitionGuard::default();
        let loop_phrase = "这是一段不断重复的循环文本。";
        assert!(!guard.push_and_should_stop(loop_phrase));
        assert!(!guard.push_and_should_stop(loop_phrase));
        assert!(guard.push_and_should_stop(loop_phrase));

        assert_eq!(
            youdao_truncate_input("1234567890abcdefghijXYZ"),
            "123456789023abcdefghij"
                .replace("abcdefghij", "bcdefghijXYZ")
                .replace("bcdefghijXYZ", "defghijXYZ")
        );
        assert_eq!(baidu_sign("app", "apple", "123", "sec").len(), 32);
        assert_eq!(youdao_sign("app", "apple", "123", "100", "sec").len(), 64);
    }

    #[test]
    fn strip_think_and_smart_join_lines() {
        assert_eq!(
            clean_vision_segment("<think>hmm</think>\n```\nHello World\n```"),
            "Hello World"
        );
        assert_eq!(
            smart_join_lines("This is a broken\nline with hy-\nphenation.\n\nNext para"),
            "This is a broken line with hyphenation.\n\nNext para"
        );
        assert_eq!(strip_preamble("译文：你好世界"), "你好世界");
    }

    #[test]
    fn model_specific_templates_and_sampling_profiles() {
        // Sakura 日译中自动注入官方 system 提示
        let sakura_msgs = build_messages(
            "おはようございます、世界。",
            "简体中文",
            "translate",
            false,
            Some("sakura-1.5b-qwen2.5-v1.0"),
        );
        assert_eq!(sakura_msgs.len(), 2);
        assert_eq!(sakura_msgs[0]["role"], "system");
        assert!(
            sakura_msgs[0]["content"]
                .as_str()
                .unwrap()
                .contains("轻小说翻译模型")
        );

        // PLaMo-3-Translate 专用模板
        let plamo_msgs = build_messages(
            "Hello world",
            "简体中文",
            "translate",
            false,
            Some("plamo-3-translate-q4"),
        );
        assert_eq!(plamo_msgs.len(), 2);
        assert!(
            plamo_msgs[0]["content"]
                .as_str()
                .unwrap()
                .contains("target_lang=zh")
        );

        // 词典模式、润色、解释 Prompt
        assert!(build_prompt("apple", "简体中文", "translate", true).contains("音标"));
        assert!(build_prompt("apple", "英语", "translate", true).contains("IPA:"));
        assert!(build_prompt("hello", "简体中文", "polish", false).contains("polish"));
        assert!(build_prompt("fn main()", "简体中文", "explain", false).contains("Explain"));

        // 采样参数检查：所有模型默认关闭思考输出
        let p_hy = get_sampling_profile(Some("HY-MT1.5-1.8B"), "translate", false);
        assert!(p_hy.disable_thinking);
        assert_eq!(p_hy.temperature, 0.20);
        let p_vis = get_sampling_profile(Some("Qwen3-VL-4B"), "translate", true);
        assert_eq!(p_vis.temperature, 0.15);
        let p_polish = get_sampling_profile(Some("Qwen3-4B-Instruct"), "polish", false);
        assert_eq!(p_polish.temperature, 0.25);
        let p_explain = get_sampling_profile(Some("gemma-3-4b-it"), "explain", false);
        assert_eq!(p_explain.temperature, 0.25);
    }

    #[test]
    fn polish_explain_capability_prompt_and_markdown_cleanup_work() {
        // 1. 传统翻译引擎
        for (api_type, expect_name) in [
            ("baidu", "百度翻译"),
            ("youdao", "有道智云"),
            ("google", "谷歌免费翻译"),
            ("bing", "必应翻译"),
            ("deepl", "DeepL"),
            ("tencent", "腾讯翻译"),
        ] {
            let cfg = AppConfig {
                engine: "api".into(),
                api_type: api_type.into(),
                ..Default::default()
            };
            let (ok, name) = current_model_supports_polish_explain(&cfg);
            assert!(!ok, "{api_type} should not support polish/explain");
            assert_eq!(name, expect_name);
        }

        // 2. 纯翻译专用本地模型（含自定义 .gguf 路径）
        for model in [
            "HY-MT1.5-1.8B-Q4_K_M",
            "Hunyuan-MT-7B-Q4_K_M",
            "HunyuanOCR-1B",
            "hyocr-v1",
            "translategemma-4b-it-Q4_K_M",
            "Sakura-14B-Qwen2.5-v1.0",
            "D:\\Models\\plamo-2-translate-Q4_K_M.gguf",
            "nllb-200-distilled-600M",
            "m2m100_418M",
            "opus-mt-en-zh",
        ] {
            let cfg = AppConfig {
                engine: "local".into(),
                local_work_mode: "text_ocr".into(),
                selected_model: model.into(),
                ..Default::default()
            };
            let (ok, label) = current_model_supports_polish_explain(&cfg);
            assert!(!ok, "{model} should be recognized as translation-only");
            assert!(!label.is_empty());
        }

        // 3. 通用本地模型与云端 LLM API
        for model in [
            "Qwen3-4B-Instruct-Q4_K_M",
            "gemma-3-4b-it-Q4_K_M",
            "Llama-3.2-3B-Instruct",
            "DeepSeek-R1-Distill-Qwen-7B",
            "GLM-4-9B-Chat",
        ] {
            let cfg = AppConfig {
                engine: "local".into(),
                local_work_mode: "text_ocr".into(),
                selected_model: model.into(),
                ..Default::default()
            };
            let (ok, _) = current_model_supports_polish_explain(&cfg);
            assert!(ok, "{model} should support polish/explain");
        }

        let api_llm = AppConfig {
            engine: "api".into(),
            api_type: "openai".into(),
            api_model: "gpt-4o-mini".into(),
            ..Default::default()
        };
        assert_eq!(
            current_model_supports_polish_explain(&api_llm),
            (true, "gpt-4o-mini".to_string())
        );

        // 4. 中文润色 Prompt 显式要求简体中文且禁 Markdown 符号
        let zh_polish = build_prompt("今天天气很好，我想出去走走。", "英语", "polish", false);
        assert!(zh_polish.contains("仅用简体中文润色"));
        assert!(zh_polish.contains("不要翻译成其他语言"));

        // 5. Markdown 粗体星号清理保留单星号与代码表达式
        assert_eq!(
            strip_markdown_bold("**核心结论**：复杂度为 O(n * log n)，**无需**额外空间。"),
            "核心结论：复杂度为 O(n * log n)，无需额外空间。"
        );
    }

    #[test]
    fn slash_n_fixer_preserves_normal_words_and_fixes_split_nt_n() {
        let mut f = SlashNStreamFixer::default();
        let mut out = String::new();
        for piece in [
            "Choose yes/no or /news and/not.",
            "第一行/n",
            "t/n第二行/",
            "n第三行/n",
        ] {
            out.push_str(&f.push(piece));
        }
        if let Some(rem) = f.finish() {
            out.push_str(&rem);
        }
        assert_eq!(out, "Choose yes/no or /news and/not.第一行\n第二行\n第三行\n");
    }

    #[test]
    fn utf8_stream_decoder_handles_split_multibyte_chinese_chunks() {
        let sample = "你好世界QuickTrans翻译🚀";
        let bytes = sample.as_bytes();
        // 按 1 字节逐字节喂入，确保任何多字节 UTF-8 拆分都不会产生 U+FFFD
        let mut dec = Utf8StreamDecoder::default();
        let mut out = String::new();
        for b in bytes {
            out.push_str(&dec.push(&[*b]));
        }
        out.push_str(&dec.finish());
        assert_eq!(out, sample);
        assert!(!out.contains('\u{FFFD}'));
    }

    #[tokio::test]
    async fn run_vision_translate_completes_without_deadlock_and_preserves_utf8() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await;

            let headers = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            sock.write_all(headers).await.unwrap();

            // 故意将中文字符的 3 字节 UTF-8 切在两次 write 之间
            let sse_body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"[SRC]\\nHello\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"\\n[TGT]\\n你好世界 yes/no\"}}]}\n\n",
                "data: [DONE]\n\n"
            )
            .as_bytes();
            let mid = sse_body.len() - 25; // 落在中文多字节内部
            sock.write_all(&sse_body[..mid]).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(15)).await;
            sock.write_all(&sse_body[mid..]).await.unwrap();
            sock.flush().await.unwrap();
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let cfg = AppConfig::default();
        let base_url = format!("http://{addr}");

        tokio::time::timeout(
            Duration::from_secs(3),
            run_vision_translate("data:image/png;base64,AA==".into(), cfg, base_url, tx),
        )
        .await
        .expect("run_vision_translate deadlocked!");

        let _ = server.await;

        let mut got_src = String::new();
        let mut got_tgt = String::new();
        let mut got_done = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                TranslateEvent::SourceComplete(s) => got_src = s,
                TranslateEvent::Chunk(c) => got_tgt.push_str(&c),
                TranslateEvent::Done => got_done = true,
                TranslateEvent::Error(e) => panic!("unexpected error: {e}"),
                _ => {}
            }
        }
        assert!(got_done);
        assert_eq!(got_src, "Hello");
        assert_eq!(got_tgt, "你好世界 yes/no");
        assert!(!got_tgt.contains('\u{FFFD}'));
    }

    #[test]
    fn stream_think_filter_strips_split_and_unclosed_blocks() {
        let mut f = StreamThinkFilter::default();
        let mut out = String::new();
        for piece in ["<thi", "nk>internal", " reasoning</th", "ink>\n\n你好", "世界<think>tail"] {
            out.push_str(&f.push(piece));
        }
        if let Some(rem) = f.finish() {
            out.push_str(&rem);
        }
        assert_eq!(out, "你好世界");
    }

    #[test]
    fn smart_join_lines_and_strip_preamble_cover_wave3_rules() {
        assert_eq!(smart_join_lines("Hello,\nworld"), "Hello, world");
        assert_eq!(
            smart_join_lines("Sentence one.\nSentence two."),
            "Sentence one.\nSentence two."
        );
        assert_eq!(smart_join_lines("Wait…\nNext"), "Wait…\nNext");
        assert_eq!(strip_preamble("TRANSLATION: Hello world"), "Hello world");
        assert_eq!(
            strip_preamble("Here's the translation: 你好"),
            "你好"
        );
        assert_eq!(strip_preamble("好的，翻译如下：你好世界"), "你好世界");
    }

    #[test]
    fn detect_tts_lang_code_matches_major_scripts() {
        assert_eq!(detect_tts_lang_code("你好世界"), "zh");
        assert_eq!(detect_tts_lang_code("Hello world"), "en");
        assert_eq!(detect_tts_lang_code("こんにちは世界"), "ja");
        assert_eq!(detect_tts_lang_code("안녕하세요"), "ko");
        assert_eq!(detect_tts_lang_code("Привет мир"), "ru");
        assert_eq!(detect_tts_lang_code("مرحبا بالعالم"), "ar");
        assert_eq!(detect_tts_lang_code("สวัสดีชาวโลก"), "th");
        assert_eq!(detect_tts_lang_code("Xin chào thế giới"), "vi");
        assert_eq!(detect_tts_lang_code("Straße über"), "de");
        assert_eq!(detect_tts_lang_code("¿Cómo estás? España"), "es");
        assert_eq!(detect_tts_lang_code("Bonjour, ça va très bien"), "fr");
    }

    #[test]
    fn repetition_detection_matches_word_dict_eligibility() {
        // 默认配置 allow_word_dict = true：普通句子/段落必须开启复读熔断，单英文词典模式关闭
        assert!(should_detect_repetition(
            "This is a normal English paragraph for translation.",
            "translate",
            true
        ));
        assert!(should_detect_repetition("这是一段普通中文文本。", "Translate", true));
        assert!(!should_detect_repetition("apple", "translate", true));
        assert!(should_detect_repetition("apple", "translate", false));
        assert!(!should_detect_repetition("Hello world.", "polish", true));
        assert!(!should_detect_repetition("Hello world.", "explain", true));
    }

    #[test]
    fn sse_handles_error_null_unterminated_eof_and_http200_json_error() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            async fn serve_once(body: &'static str, content_type: &'static str) -> String {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(async move {
                    if let Ok((mut s, _)) = listener.accept().await {
                        let mut buf = [0u8; 4096];
                        let _ = s.read(&mut buf).await;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = s.write_all(resp.as_bytes()).await;
                        let _ = s.shutdown().await;
                    }
                });
                format!("http://{addr}/v1/chat/completions")
            }

            // 1. `"error": null` 不得误报，正常输出译文
            let url1 = serve_once(
                "data: {\"error\":null,\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: [DONE]\n\n",
                "text/event-stream",
            )
            .await;
            let (tx1, mut rx1) = mpsc::unbounded_channel();
            post_sse_stream(&url1, &json!({}), None, false, true, &tx1)
                .await
                .expect("error:null must succeed");
            drop(tx1);
            let mut got1 = String::new();
            while let Some(ev) = rx1.recv().await {
                if let TranslateEvent::Chunk(c) = ev {
                    got1.push_str(&c);
                }
            }
            assert_eq!(got1, "你好");

            // 2. 无末尾换行符的残余尾帧内容与错误均被处理
            let url2 = serve_once(
                "data: {\"choices\":[{\"delta\":{\"content\":\"尾帧内容\"}}]}",
                "text/event-stream",
            )
            .await;
            let (tx2, mut rx2) = mpsc::unbounded_channel();
            post_sse_stream(&url2, &json!({}), None, false, true, &tx2)
                .await
                .unwrap();
            drop(tx2);
            let mut got2 = String::new();
            while let Some(ev) = rx2.recv().await {
                if let TranslateEvent::Chunk(c) = ev {
                    got2.push_str(&c);
                }
            }
            assert_eq!(got2, "尾帧内容");

            let url2_err = serve_once(
                "data: {\"error\":{\"message\":\"eof_boom\"}}",
                "text/event-stream",
            )
            .await;
            let (tx2e, _rx2e) = mpsc::unbounded_channel();
            let err2 = post_sse_stream(&url2_err, &json!({}), None, false, true, &tx2e)
                .await
                .expect_err("EOF error frame must not be dropped");
            assert!(err2.contains("eof_boom"), "got: {err2}");

            // 3. HTTP 200 非 SSE 纯 JSON 错误体不得静默吞掉
            let url3 = serve_once(
                "{\"error\":{\"message\":\"invalid_api_key\",\"code\":401}}",
                "application/json",
            )
            .await;
            let (tx3, _rx3) = mpsc::unbounded_channel();
            let err3 = post_sse_stream(&url3, &json!({}), None, false, true, &tx3)
                .await
                .expect_err("HTTP 200 JSON error body must return Err");
            assert!(err3.contains("invalid_api_key"), "got: {err3}");
        });
    }

    #[test]
    fn dropped_receiver_cancels_think_and_vision_streams_immediately() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            async fn start_slow_think_server() -> String {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(async move {
                    if let Ok((mut s, _)) = listener.accept().await {
                        let mut buf = [0u8; 4096];
                        let _ = s.read(&mut buf).await;
                        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
                        let _ = s.write_all(headers.as_bytes()).await;
                        let first = "data: {\"choices\":[{\"delta\":{\"content\":\"<think>reasoning\"}}]}\n\n";
                        let frame = format!("{:x}\r\n{}\r\n", first.len(), first);
                        let _ = s.write_all(frame.as_bytes()).await;
                        // 持续缓慢发送 think token 长达 10 秒
                        for _ in 0..100 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            let piece = "data: {\"choices\":[{\"delta\":{\"content\":\"...\"}}]}\n\n";
                            let chunk = format!("{:x}\r\n{}\r\n", piece.len(), piece);
                            if s.write_all(chunk.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                    }
                });
                format!("http://{addr}")
            }

            // 1. `<think>` 阶段 drop rx 后 post_sse_stream 立刻中止
            let base1 = start_slow_think_server().await;
            let url1 = format!("{base1}/v1/chat/completions");
            let (tx1, rx1) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                drop(rx1);
            });
            let t0 = std::time::Instant::now();
            let _ = post_sse_stream(&url1, &json!({}), None, false, true, &tx1).await;
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "post_sse_stream in <think> did not cancel promptly: {:?}",
                t0.elapsed()
            );

            // 2. 视觉翻译转发在 drop rx 后立刻中止，释放上游流与锁
            let base2 = start_slow_think_server().await;
            let (tx2, rx2) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                drop(rx2);
            });
            let cfg = AppConfig {
                selected_vision_model: "Qwen3-VL-4B".into(),
                local_work_mode: "vision".into(),
                ..Default::default()
            };
            let t1 = std::time::Instant::now();
            run_vision_translate("data:image/png;base64,AA==".into(), cfg, base2, tx2).await;
            assert!(
                t1.elapsed() < Duration::from_secs(2),
                "run_vision_translate did not cancel promptly: {:?}",
                t1.elapsed()
            );
        });
    }

    #[test]
    fn openai_url_preserves_query_and_google_uses_post_form_for_long_cjk() {
        assert_eq!(
            build_openai_completions_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_openai_completions_url("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_openai_completions_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_openai_completions_url(
                "https://my.openai.azure.com/openai/deployments/gpt4o?api-version=2024-02-01"
            ),
            "https://my.openai.azure.com/openai/deployments/gpt4o/chat/completions?api-version=2024-02-01"
        );
        assert_eq!(
            build_openai_completions_url(
                "https://my.openai.azure.com/openai/deployments/gpt4o/chat/completions?api-version=2024-02-01"
            ),
            "https://my.openai.azure.com/openai/deployments/gpt4o/chat/completions?api-version=2024-02-01"
        );

        let long_cjk = "测".repeat(2500);
        let client = reqwest::Client::new();
        let req = build_google_translate_request(
            &client,
            "https://translate.googleapis.com/translate_a/single",
            &long_cjk,
            "en",
        )
        .build()
        .unwrap();
        assert_eq!(req.method(), reqwest::Method::POST);
        assert!(
            req.url().as_str().len() < 120,
            "URL must stay short and not carry q in query: {}",
            req.url()
        );
        assert!(!req.url().as_str().contains("q="));
        let body = req
            .body()
            .and_then(|b| b.as_bytes())
            .expect("POST form body must be present");
        let body_str = std::str::from_utf8(body).unwrap();
        assert!(body_str.starts_with("q="));
        assert!(body_str.len() > 20_000);
    }
}
