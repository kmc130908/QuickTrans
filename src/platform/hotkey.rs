use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    RegisterHotKey, UnregisterHotKey, VK_ADD, VK_SHIFT,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

fn tokenize_hotkey_spec(spec: &str) -> Result<Vec<&str>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("热键不能为空".into());
    }
    let mut tokens = Vec::new();
    let mut rest = trimmed;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Err("热键格式无效（存在多余的 +）".into());
        }
        // 末尾剩余单个 "+" 表示主按键本身就是 '+'（如 "Ctrl++" / "Ctrl+Shift++"）
        if rest == "+" {
            tokens.push("+");
            break;
        }
        if let Some(pos) = rest.find('+') {
            let head = rest[..pos].trim();
            if head.is_empty() {
                return Err("热键格式无效（存在多余的 +）".into());
            }
            tokens.push(head);
            rest = &rest[pos + 1..];
        } else {
            tokens.push(rest.trim());
            break;
        }
    }
    Ok(tokens)
}

/// 允许无修饰键独立注册的功能键白名单（仅 F1–F12）
fn is_standalone_allowed_vk(vk: u32) -> bool {
    (0x70..=0x7B).contains(&vk)
}

/// 解析 "Ctrl+Q" / "Alt+Shift+S" / "Ctrl++" / "Ctrl+F2" 等热键字符串
pub fn parse_hotkey(spec: &str) -> Result<ParsedHotkey, String> {
    let tokens = tokenize_hotkey_spec(spec)?;
    let mut modifiers = 0u32;
    let mut vk: Option<u32> = None;

    for p in tokens {
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL.0,
            "alt" => modifiers |= MOD_ALT.0,
            "shift" => modifiers |= MOD_SHIFT.0,
            "win" | "windows" => modifiers |= MOD_WIN.0,
            other => {
                if vk.is_some() {
                    return Err("只能包含一个主键".into());
                }
                vk = Some(parse_vk(other).ok_or_else(|| format!("无法识别按键「{p}」"))?);
            }
        }
    }

    let key = vk.ok_or_else(|| "缺少主键，例如 Ctrl+Q 里的 Q".to_string())?;
    if modifiers == 0 && !is_standalone_allowed_vk(key) {
        return Err("热键必须包含 Ctrl / Alt / Shift / Win 修饰键（或使用 F1–F12 功能键）".into());
    }
    Ok(ParsedHotkey { modifiers, vk: key })
}

fn parse_vk(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_alphabetic() {
            return Some(b.to_ascii_uppercase() as u32);
        }
        if b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    if let Some(num) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&num)
    {
        return Some(0x70 + num - 1);
    }
    if let Some(num) = key.strip_prefix('d').and_then(|n| n.parse::<u32>().ok())
        && num <= 9
    {
        return Some(b'0' as u32 + num);
    }
    if let Some(num) = key
        .strip_prefix("numpad")
        .or_else(|| key.strip_prefix("num"))
        .and_then(|n| n.parse::<u32>().ok())
        && num <= 9
    {
        return Some(0x60 + num);
    }
    match key {
        "space" => Some(0x20),
        "tab" => Some(0x09),
        "enter" | "return" => Some(0x0D),
        "esc" | "escape" => Some(0x1B),
        "back" | "backspace" => Some(0x08),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        "printscreen" | "prtsc" | "snapshot" => Some(0x2C),
        "pause" => Some(0x13),
        "capslock" => Some(0x14),
        "numlock" => Some(0x90),
        "scrolllock" => Some(0x91),
        "multiply" => Some(0x6A),
        "add" => Some(0x6B),
        "subtract" => Some(0x6D),
        "decimal" => Some(0x6E),
        "divide" => Some(0x6F),
        "oemtilde" | "`" | "~" => Some(0xC0),
        "oemminus" | "-" => Some(0xBD),
        "oemplus" | "=" | "+" => Some(0xBB),
        "oemopenbrackets" | "[" => Some(0xDB),
        "oemclosebrackets" | "]" => Some(0xDD),
        "oemsemicolon" | ";" | ":" => Some(0xBA),
        "oemquotes" | "'" | "\"" => Some(0xDE),
        "oempipe" | "oem5" | "\\" | "|" => Some(0xDC),
        "oemcomma" | "," => Some(0xBC),
        "oemperiod" | "." => Some(0xBE),
        "oemquestion" | "/" => Some(0xBF),
        _ => None,
    }
}

/// 0 常驻即时探测系统热键是否可用（注册后立刻注销，§6.28 跳过自身已持热键）
pub fn probe_system_available(spec: &str, own_hotkeys: &[&str]) -> Result<(), String> {
    let parsed = parse_hotkey(spec)?;
    for own in own_hotkeys {
        if let Ok(o) = parse_hotkey(own)
            && o == parsed
        {
            return Ok(());
        }
    }
    unsafe {
        const PROBE_ID: i32 = 0x7E01;
        let mods = HOT_KEY_MODIFIERS(parsed.modifiers | MOD_NOREPEAT.0);
        if RegisterHotKey(None, PROBE_ID, mods, parsed.vk).is_ok() {
            let _ = UnregisterHotKey(None, PROBE_ID);
            Ok(())
        } else {
            Err("system_occupied".into())
        }
    }
}

/// 按解析后的标准 `(modifiers, vk)` 检测常见系统/软件冲突（对修饰键顺序不敏感）
pub fn common_conflict_label(spec: &str) -> Option<&'static str> {
    let parsed = parse_hotkey(spec).ok()?;
    let m = parsed.modifiers;
    let vk = parsed.vk;

    if (m & MOD_WIN.0) != 0 {
        return Some("Windows 系统快捷键");
    }

    let ctrl = MOD_CONTROL.0;
    let alt = MOD_ALT.0;
    let shift = MOD_SHIFT.0;

    match (m, vk) {
        (x, 0x43) if x == ctrl => Some("系统复制"),
        (x, 0x56) if x == ctrl => Some("系统粘贴"),
        (x, 0x58) if x == ctrl => Some("系统剪切"),
        (x, 0x5A) if x == ctrl => Some("系统撤销"),
        (x, 0x59) if x == ctrl => Some("系统重做"),
        (x, 0x41) if x == ctrl => Some("全选"),
        (x, 0x53) if x == ctrl => Some("保存"),
        (x, 0x46) if x == ctrl => Some("查找"),
        (x, 0x50) if x == ctrl => Some("打印"),
        (x, 0x57) if x == ctrl => Some("关闭标签页"),
        (x, 0x54) if x == ctrl => Some("新建标签页"),
        (x, 0x4E) if x == ctrl => Some("新建窗口"),
        (x, 0x73) if x == alt => Some("关闭窗口"),
        (x, 0x09) if x == alt => Some("切换窗口"),
        (x, 0x20) if x == alt => Some("窗口系统菜单"),
        (x, 0x41) if x == alt => Some("微信截图"),
        (x, 0x52) if x == alt => Some("AMD 驱动性能浮层"),
        (x, 0x41) if x == (ctrl | alt) => Some("QQ 截图"),
        (x, 0x57) if x == (ctrl | alt) => Some("微信热键"),
        (x, 0x5A) if x == (ctrl | alt) => Some("QQ 快捷消息"),
        (x, 0x2E) if x == (ctrl | alt) => Some("系统安全界面"),
        (x, 0x1B) if x == (ctrl | shift) => Some("任务管理器"),
        (x, 0x53) if x == (ctrl | shift) => Some("另存为/截图"),
        (x, 0x41) if x == (ctrl | shift) => Some("常见软件快捷操作"),
        _ => None,
    }
}

/// 实时检测 Shift 物理键是否按下（补偿 GPUI Windows 把 Shift+标点归一化后清掉 `modifiers.shift` 的行为）
pub fn is_shift_key_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

/// 实时检测小键盘 `+` (`VK_ADD`) 是否按下，用以区分主键盘 `=+` (`VK_OEM_PLUS`) 与小键盘 `Add`
pub fn is_numpad_add_key_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_ADD.0 as i32) as u16 & 0x8000) != 0 }
}

/// 把 GPUI `KeyDownEvent` 按键信息格式化为规范热键字符串（如 `"Ctrl+Q"`、`"Alt+W"`、`"Ctrl++"`、`"Ctrl+Shift++"`、`"F8"`）。
/// 仅拦截带 `Ctrl` / `Alt` / `Win` 修饰键的组合或独立 `F1`–`F12` 功能键；普通字符与编辑键返回 `None` 保留手动输入能力。
pub fn format_recorded_keystroke(
    control: bool,
    alt: bool,
    shift: bool,
    win: bool,
    raw_key: &str,
    numpad_add: bool,
) -> Option<String> {
    let key_lower = raw_key.trim().to_ascii_lowercase();
    if key_lower.is_empty() {
        return None;
    }

    let is_fn_key = key_lower
        .strip_prefix('f')
        .and_then(|n| n.parse::<u32>().ok())
        .is_some_and(|n| (1..=12).contains(&n));

    let has_primary_mod = control || alt || win;
    // 未按 Ctrl/Alt/Win 且不是 F1-F12 时，交还给输入框做正常手动输入或裸键拦截提示
    if !has_primary_mod && !is_fn_key {
        return None;
    }

    let mut eff_shift = shift;
    let main_key: String = match key_lower.as_str() {
        // 单独修饰键不构成完整热键
        "control" | "ctrl" | "alt" | "shift" | "win" | "meta" | "super" | "command" => {
            return None;
        }
        "+" => {
            if numpad_add {
                "Add".into()
            } else {
                "+".into()
            }
        }
        "=" => {
            if eff_shift {
                "+".into()
            } else {
                "=".into()
            }
        }
        // GPUI Windows 对 Shift+数字/标点会产出移位字符并清空 modifiers.shift，这里还原标准主键并补回 Shift
        "!" => {
            eff_shift = true;
            "1".into()
        }
        "@" => {
            eff_shift = true;
            "2".into()
        }
        "#" => {
            eff_shift = true;
            "3".into()
        }
        "$" => {
            eff_shift = true;
            "4".into()
        }
        "%" => {
            eff_shift = true;
            "5".into()
        }
        "^" => {
            eff_shift = true;
            "6".into()
        }
        "&" => {
            eff_shift = true;
            "7".into()
        }
        "*" => {
            eff_shift = true;
            "8".into()
        }
        "(" => {
            eff_shift = true;
            "9".into()
        }
        ")" => {
            eff_shift = true;
            "0".into()
        }
        "_" => {
            eff_shift = true;
            "-".into()
        }
        "~" => {
            eff_shift = true;
            "`".into()
        }
        "{" => {
            eff_shift = true;
            "[".into()
        }
        "}" => {
            eff_shift = true;
            "]".into()
        }
        "|" => {
            eff_shift = true;
            "\\".into()
        }
        ":" => {
            eff_shift = true;
            ";".into()
        }
        "\"" => {
            eff_shift = true;
            "'".into()
        }
        "<" => {
            eff_shift = true;
            ",".into()
        }
        ">" => {
            eff_shift = true;
            ".".into()
        }
        "?" => {
            eff_shift = true;
            "/".into()
        }
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "enter" | "return" => "Enter".into(),
        "escape" | "esc" => "Esc".into(),
        "backspace" => "Backspace".into(),
        "insert" => "Insert".into(),
        "delete" => "Delete".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        other if other.len() == 1 && other.as_bytes()[0].is_ascii_alphabetic() => {
            other.to_ascii_uppercase()
        }
        other if other.len() == 1 && other.as_bytes()[0].is_ascii_digit() => other.to_string(),
        other
            if other
                .strip_prefix('f')
                .and_then(|n| n.parse::<u32>().ok())
                .is_some_and(|n| (1..=24).contains(&n)) =>
        {
            other.to_ascii_uppercase()
        }
        other if matches!(other, "`" | "-" | "[" | "]" | "\\" | ";" | "'" | "," | "." | "/") => {
            other.to_string()
        }
        _ => return None,
    };

    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if control {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if eff_shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    parts.push(&main_key);
    let spec = parts.join("+");
    parse_hotkey(&spec).ok()?;
    Some(spec)
}

/// 批量校验设置页 4 组热键（每项为 `(spec, allow_empty)`）：
/// 任一必填项为空、格式非法（含裸单键）或存在两项解析后重复，返回 `Err((slot_idx, reason))`。
pub fn validate_hotkey_slots(slots: &[(&str, bool)]) -> Result<(), (usize, String)> {
    let mut seen: Vec<(usize, ParsedHotkey)> = Vec::with_capacity(slots.len());
    for (idx, &(raw, allow_empty)) in slots.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if allow_empty {
                continue;
            }
            return Err((idx, "热键不能为空".into()));
        }
        let parsed = parse_hotkey(trimmed).map_err(|e| (idx, e))?;
        if seen.iter().any(|&(_, prev)| prev == parsed) {
            return Err((idx, "与其他热键重复".into()));
        }
        seen.push((idx, parsed));
    }
    Ok(())
}

/// 在设置页录制新热键时处理单槽更新与智能互换：
/// 若录制的组合键恰好与另一槽位重复，且当前槽位原有合法非空热键，则自动把两槽位热键互换，一次完成无冲突。
pub fn resolve_recorded_hotkey_update(
    current: &[String; 4],
    slot: usize,
    recorded: &str,
) -> ([String; 4], Option<usize>) {
    let mut next = current.clone();
    if slot >= 4 {
        return (next, None);
    }
    let Ok(new_parsed) = parse_hotkey(recorded) else {
        return (next, None);
    };

    let prev_slot_val = current[slot].trim();
    let prev_slot_valid = !prev_slot_val.is_empty() && parse_hotkey(prev_slot_val).is_ok();

    let mut swapped_with = None;
    for (i, other) in current.iter().enumerate() {
        if i == slot {
            continue;
        }
        if let Ok(other_parsed) = parse_hotkey(other)
            && other_parsed == new_parsed
            && prev_slot_valid
        {
            next[i] = prev_slot_val.to_string();
            swapped_with = Some(i);
            break;
        }
    }
    next[slot] = recorded.to_string();
    (next, swapped_with)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hotkeys_correctly() {
        let p = parse_hotkey("Ctrl+Shift+Q").unwrap();
        assert_eq!(p.modifiers, MOD_CONTROL.0 | MOD_SHIFT.0);
        assert_eq!(p.vk, b'Q' as u32);

        let f12 = parse_hotkey("Alt+F12").unwrap();
        assert_eq!(f12.modifiers, MOD_ALT.0);
        assert_eq!(f12.vk, 0x7B);

        assert_eq!(parse_hotkey("Ctrl+;").unwrap().vk, 0xBA);
        assert_eq!(parse_hotkey("Alt+Numpad5").unwrap().vk, 0x65);
        assert_eq!(parse_hotkey("Ctrl+Backspace").unwrap().vk, 0x08);

        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("").is_err());
        assert_eq!(common_conflict_label("Alt+A"), Some("微信截图"));
        assert_eq!(common_conflict_label("Alt+R"), Some("AMD 驱动性能浮层"));
        assert_eq!(common_conflict_label("Alt+T"), None);
        // 修饰键顺序无关
        assert_eq!(common_conflict_label("Alt+Ctrl+A"), Some("QQ 截图"));
        assert_eq!(common_conflict_label("Win+V"), Some("Windows 系统快捷键"));
    }

    #[test]
    fn parse_hotkey_handles_plus_key_and_rejects_bare_keys() {
        // 支持主按键为 '+' 的组合（Ctrl++ / Ctrl+Shift++）
        let plus = parse_hotkey("Ctrl++").expect("Ctrl++ must parse");
        assert_eq!(plus.modifiers, MOD_CONTROL.0);
        assert_eq!(plus.vk, 0xBB);

        let shift_plus = parse_hotkey("Ctrl+Shift++").expect("Ctrl+Shift++ must parse");
        assert_eq!(shift_plus.modifiers, MOD_CONTROL.0 | MOD_SHIFT.0);
        assert_eq!(shift_plus.vk, 0xBB);

        // 畸形多余 '+' 必须拒绝
        assert!(parse_hotkey("Ctrl+++Q").is_err());
        assert!(parse_hotkey("Ctrl+Q+").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());

        // 禁止无修饰键的普通裸单键劫持全局输入
        assert!(parse_hotkey("Q").is_err());
        assert!(parse_hotkey("Space").is_err());
        assert!(parse_hotkey("Enter").is_err());
        assert!(parse_hotkey("+").is_err());

        // 独立功能键白名单 F1–F12 放行
        let f8 = parse_hotkey("F8").expect("standalone F8 should be allowed");
        assert_eq!(f8.modifiers, 0);
        assert_eq!(f8.vk, 0x77);
        assert!(parse_hotkey("F12").is_ok());
    }

    #[test]
    fn settings_hotkey_recording_swap_and_validation() {
        // 1. 组合键录制：普通组合、Ctrl++ / Ctrl+Shift++ / 小键盘 Add / 独立 F8
        assert_eq!(
            format_recorded_keystroke(true, false, false, false, "e", false).as_deref(),
            Some("Ctrl+E")
        );
        assert_eq!(
            format_recorded_keystroke(false, true, false, false, "w", false).as_deref(),
            Some("Alt+W")
        );
        assert_eq!(
            format_recorded_keystroke(true, false, false, false, "+", false).as_deref(),
            Some("Ctrl++")
        );
        assert_eq!(
            format_recorded_keystroke(true, false, true, false, "+", false).as_deref(),
            Some("Ctrl+Shift++")
        );
        assert_eq!(
            format_recorded_keystroke(true, false, false, false, "+", true).as_deref(),
            Some("Ctrl+Add")
        );
        assert_eq!(
            format_recorded_keystroke(false, false, false, false, "f8", false).as_deref(),
            Some("F8")
        );
        // 无主修饰键的普通字符/Shift+字符不拦截，保留手动输入能力（裸单键在校验阶段拦截）
        assert_eq!(
            format_recorded_keystroke(false, false, false, false, "q", false),
            None
        );
        assert_eq!(
            format_recorded_keystroke(false, false, true, false, "q", false),
            None
        );

        // 2. 录制时直接互换两组热键（Alt+Q <-> Alt+W）一步完成且无冲突
        let cur = [
            "Alt+Q".to_string(),
            "Alt+W".to_string(),
            "Alt+C".to_string(),
            "Alt+T".to_string(),
        ];
        let (swapped, peer) = resolve_recorded_hotkey_update(&cur, 0, "Alt+W");
        assert_eq!(peer, Some(1));
        assert_eq!(swapped[0], "Alt+W");
        assert_eq!(swapped[1], "Alt+Q");
        assert!(validate_hotkey_slots(&[
            (&swapped[0], false),
            (&swapped[1], false),
            (&swapped[2], true),
            (&swapped[3], false),
        ])
        .is_ok());

        // 3. 批量校验拦截裸单键、半成品输入、必填为空、跨槽位重复（含 Ctrl++ 与 Ctrl+= 等价重复）
        assert!(validate_hotkey_slots(&[
            ("Q", false),
            ("Alt+S", false),
            ("", true),
            ("Alt+T", false),
        ])
        .is_err());
        assert!(validate_hotkey_slots(&[
            ("Ctrl+", false),
            ("Alt+S", false),
            ("Alt+C", true),
            ("Alt+T", false),
        ])
        .is_err());
        assert!(validate_hotkey_slots(&[
            ("Alt+W", false),
            ("Alt+W", false),
            ("Alt+C", true),
            ("Alt+T", false),
        ])
        .is_err());
        assert!(validate_hotkey_slots(&[
            ("Ctrl++", false),
            ("Ctrl+=", false),
            ("Alt+C", true),
            ("Alt+T", false),
        ])
        .is_err());
        // 合法组合（含 Ctrl++ 与纯 OCR 留空）必须放行
        assert!(validate_hotkey_slots(&[
            ("Ctrl++", false),
            ("Alt+S", false),
            ("", true),
            ("Alt+T", false),
        ])
        .is_ok());
    }
}
