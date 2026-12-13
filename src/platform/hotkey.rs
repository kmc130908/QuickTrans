use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

/// 解析 "Ctrl+Q" / "Alt+Shift+S" / "Ctrl+F2" 等热键字符串
pub fn parse_hotkey(spec: &str) -> Result<ParsedHotkey, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("热键不能为空".into());
    }
    let mut modifiers = 0u32;
    let mut vk: Option<u32> = None;

    for raw in trimmed.split('+') {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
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
        "oemplus" | "=" => Some(0xBB),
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
}
