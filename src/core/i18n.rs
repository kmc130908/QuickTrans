use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

#[cfg(test)]
pub const SUPPORTED_CODES: [&str; 5] = ["zh-CN", "zh-TW", "en", "ja", "ko"];

static TABLES: OnceLock<HashMap<&'static str, HashMap<String, String>>> = OnceLock::new();
static CURRENT_CODE: RwLock<&'static str> = RwLock::new("zh-CN");

fn load_tables() -> &'static HashMap<&'static str, HashMap<String, String>> {
    TABLES.get_or_init(|| {
        let raw: [(&'static str, &'static str); 5] = [
            ("zh-CN", include_str!("../../assets/i18n/zh-CN.json")),
            ("zh-TW", include_str!("../../assets/i18n/zh-TW.json")),
            ("en", include_str!("../../assets/i18n/en.json")),
            ("ja", include_str!("../../assets/i18n/ja.json")),
            ("ko", include_str!("../../assets/i18n/ko.json")),
        ];
        let mut map = HashMap::with_capacity(5);
        for (code, json) in raw {
            let parsed: HashMap<String, String> =
                serde_json::from_str(json.trim_start_matches('\u{feff}'))
                    .unwrap_or_else(|e| panic!("invalid i18n json for {code}: {e}"));
            map.insert(code, parsed);
        }
        map
    })
}

pub const ALL_TARGET_LANGUAGES: [&str; 14] = [
    "简体中文",
    "繁体中文",
    "英语",
    "日语",
    "韩语",
    "法语",
    "德语",
    "西班牙语",
    "俄语",
    "葡萄牙语",
    "意大利语",
    "阿拉伯语",
    "泰语",
    "越南语",
];

fn resolve_locale_tag(raw: &str) -> &'static str {
    let norm = raw.trim().replace('_', "-").to_ascii_lowercase();
    if norm.starts_with("zh-tw")
        || norm.starts_with("zh-hk")
        || norm.starts_with("zh-mo")
        || norm.contains("hant")
    {
        "zh-TW"
    } else if norm.starts_with("zh") {
        "zh-CN"
    } else if norm.starts_with("ja") {
        "ja"
    } else if norm.starts_with("ko") {
        "ko"
    } else {
        "en"
    }
}

pub fn resolve_language_code(setting: &str) -> &'static str {
    let s = setting.trim().replace('_', "-").to_ascii_lowercase();
    match s.as_str() {
        "zh-cn" | "zh-hans" | "chinesesimplified" => return "zh-CN",
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" | "chinesetraditional" => {
            return "zh-TW";
        }
        "en" | "en-us" | "en-gb" | "english" => return "en",
        "ja" | "ja-jp" | "japanese" => return "ja",
        "ko" | "ko-kr" | "korean" => return "ko",
        _ => {}
    }

    let sys = sys_locale::get_locale().unwrap_or_else(|| "en".into());
    resolve_locale_tag(&sys)
}

pub fn apply(setting: &str) -> &'static str {
    let _ = load_tables();
    let code = resolve_language_code(setting);
    if let Ok(mut guard) = CURRENT_CODE.write() {
        *guard = code;
    }
    code
}

pub fn current_code() -> &'static str {
    CURRENT_CODE.read().map(|g| *g).unwrap_or("zh-CN")
}

pub fn t(key: &str) -> String {
    let tables = load_tables();
    let code = current_code();
    if let Some(table) = tables.get(code)
        && let Some(val) = table.get(key)
        && !val.is_empty()
    {
        return val.clone();
    }
    if let Some(fb) = tables.get("zh-CN")
        && let Some(val) = fb.get(key)
    {
        return val.clone();
    }
    key.to_string()
}

/// 单次扫描解析 C# 风格 `{idx}` / `{idx:fmt}` 占位符，避免顺序替换注入，
/// 并支持 `{1:F1}`、`{0:D2}` 以及 `{{` / `}}` 转义。
pub fn format_template(template: &str, args: &[&str]) -> String {
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0;

    while i < len {
        match bytes[i] {
            b'{' => {
                if i + 1 < len && bytes[i + 1] == b'{' {
                    out.push('{');
                    i += 2;
                    continue;
                }
                if let Some(rel_end) = template[i + 1..].find('}') {
                    let end = i + 1 + rel_end;
                    let inner = &template[i + 1..end];
                    let (idx_part, fmt_part) = match inner.split_once(':') {
                        Some((idx, fmt)) => (idx.trim(), Some(fmt.trim())),
                        None => (inner.trim(), None),
                    };
                    if let Ok(idx) = idx_part.parse::<usize>()
                        && let Some(&arg) = args.get(idx)
                    {
                        if let Some(fmt) = fmt_part {
                            out.push_str(&format_arg_with_spec(arg, fmt));
                        } else {
                            out.push_str(arg);
                        }
                        i = end + 1;
                        continue;
                    }
                }
                out.push('{');
                i += 1;
            }
            b'}' => {
                if i + 1 < len && bytes[i + 1] == b'}' {
                    out.push('}');
                    i += 2;
                } else {
                    out.push('}');
                    i += 1;
                }
            }
            _ => {
                let ch = template[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

fn format_arg_with_spec(arg: &str, fmt: &str) -> String {
    if fmt.is_empty() {
        return arg.to_string();
    }
    let mut chars = fmt.chars();
    if let Some(kind) = chars.next() {
        let rest = chars.as_str();
        match kind {
            'F' | 'f' => {
                let prec = if rest.is_empty() {
                    2
                } else if let Ok(p) = rest.parse::<usize>() {
                    p.min(12)
                } else {
                    return arg.to_string();
                };
                if let Ok(val) = arg.trim().parse::<f64>() {
                    return format!("{val:.prec$}");
                }
            }
            'D' | 'd' => {
                if let Ok(width) = rest.parse::<usize>()
                    && let Ok(val) = arg.trim().parse::<i64>()
                {
                    return format!("{val:0width$}");
                }
            }
            _ => {}
        }
    }
    arg.to_string()
}

/// 兼容 C# `{0}`, `{1:F1}` 风格占位符格式化
pub fn format(key: &str, args: &[&str]) -> String {
    format_template(&t(key), args)
}

pub fn default_target_language_for_ui(ui_code: &str) -> &'static str {
    match resolve_language_code(ui_code) {
        "zh-TW" => "繁体中文",
        "en" => "英语",
        "ja" => "日语",
        "ko" => "韩语",
        _ => "简体中文",
    }
}

pub fn default_quick_languages_for_ui(ui_code: &str) -> Vec<String> {
    match resolve_language_code(ui_code) {
        "zh-TW" => vec!["繁体中文", "简体中文", "英语", "日语"],
        "en" => vec!["英语", "简体中文", "日语", "法语"],
        "ja" => vec!["日语", "简体中文", "英语", "韩语"],
        "ko" => vec!["韩语", "简体中文", "英语", "日语"],
        _ => vec!["简体中文", "英语", "日语", "韩语"],
    }
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn lang_display_name(canonical: &str) -> String {
    let key = match canonical {
        "简体中文" => "Str_Lang_ZhCn",
        "繁体中文" | "繁體中文" => "Str_Lang_ZhTw",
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
        _ => return canonical.to_string(),
    };
    t(key)
}

pub fn lang_short_label(canonical: &str) -> String {
    let key = match canonical {
        "简体中文" => "Str_LangShort_ZhCn",
        "繁体中文" | "繁體中文" => "Str_LangShort_ZhTw",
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
        _ => {
            return canonical.chars().take(2).collect();
        }
    };
    t(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn all_five_languages_have_identical_keys_and_no_empty_values() {
        let tables = load_tables();
        let zh_cn = tables.get("zh-CN").expect("zh-CN missing");
        assert!(
            zh_cn.len() >= 710,
            "expected >= 710 i18n keys, got {}",
            zh_cn.len()
        );
        let base_keys: BTreeSet<&String> = zh_cn.keys().collect();

        for code in SUPPORTED_CODES {
            let table = tables.get(code).unwrap_or_else(|| panic!("missing {code}"));
            let keys: BTreeSet<&String> = table.keys().collect();
            let missing: Vec<_> = base_keys.difference(&keys).collect();
            let extra: Vec<_> = keys.difference(&base_keys).collect();
            assert!(missing.is_empty(), "{code} missing keys: {missing:?}");
            assert!(extra.is_empty(), "{code} extra keys: {extra:?}");
            for (k, v) in table {
                assert!(!v.is_empty(), "{code} has empty value for key {k}");
            }
        }
    }

    #[test]
    fn language_switch_and_placeholder_format_work() {
        apply("en");
        assert_eq!(current_code(), "en");
        assert_eq!(lang_display_name("英语"), t("Str_Lang_En"));

        apply("zh-CN");
        assert_eq!(current_code(), "zh-CN");
        assert_eq!(default_target_language_for_ui("ja"), "日语");
    }

    #[test]
    fn format_template_handles_specifiers_and_no_injection() {
        assert_eq!(
            format_template("正在下载 {0}：{1:F1} / {2:F1} MB", &["pkg", "12.345", "100"]),
            "正在下载 pkg：12.3 / 100.0 MB"
        );
        // 顺序替换注入防护：arg0 含 `{1}` 不会被替换为 arg1
        assert_eq!(
            format_template("{0} -> {1}", &["literal {1}", "REPLACED"]),
            "literal {1} -> REPLACED"
        );
        // 转义与未知占位符保留
        assert_eq!(format_template("{{0}} {0} {9}", &["ok"]), "{0} ok {9}");
        // 整数补零
        assert_eq!(format_template("{0:D2}:{1:D2}", &["7", "3"]), "07:03");
    }

    #[test]
    fn locale_underscore_normalization_works() {
        assert_eq!(resolve_language_code("zh_tw"), "zh-TW");
        assert_eq!(resolve_language_code("zh_HK"), "zh-TW");
        assert_eq!(resolve_language_code("zh_cn"), "zh-CN");
        assert_eq!(resolve_language_code("en_US"), "en");
        assert_eq!(resolve_language_code("ja_JP"), "ja");
        assert_eq!(resolve_language_code("ko_KR"), "ko");
        assert_eq!(resolve_locale_tag("zh_tw"), "zh-TW");
        assert_eq!(resolve_locale_tag("zh_Hant_TW"), "zh-TW");
        assert_eq!(resolve_locale_tag(""), "en");
    }

    #[test]
    fn all_referenced_i18n_keys_in_src_exist_in_all_five_locales() {
        let tables = load_tables();
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");

        fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.is_dir() {
                        collect_rs_files(&p, out);
                    } else if p.extension().is_some_and(|e| e == "rs") {
                        out.push(p);
                    }
                }
            }
        }

        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        assert!(!files.is_empty(), "expected rust source files under src/");

        let mut referenced = BTreeSet::new();
        for path in &files {
            let content = std::fs::read_to_string(path).unwrap_or_default();
            for pat in ["i18n::t(\"", "i18n::format(\""] {
                let mut rest = content.as_str();
                while let Some(pos) = rest.find(pat) {
                    let after = &rest[pos + pat.len()..];
                    if let Some(end) = after.find('"') {
                        let key = &after[..end];
                        if !key.is_empty() && !key.contains('{') {
                            referenced.insert(key.to_string());
                        }
                        rest = &after[end + 1..];
                    } else {
                        break;
                    }
                }
            }
        }

        assert!(
            referenced.len() >= 50,
            "expected >= 50 i18n keys referenced across UI, got {}",
            referenced.len()
        );

        let mut missing_report = Vec::new();
        for key in &referenced {
            for code in SUPPORTED_CODES {
                if !tables[code].contains_key(key) {
                    missing_report.push(format!("{code}:{key}"));
                }
            }
        }
        assert!(
            missing_report.is_empty(),
            "missing i18n keys referenced in src/: {missing_report:?}"
        );
    }
}
