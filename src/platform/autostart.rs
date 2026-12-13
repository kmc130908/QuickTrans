use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "QuickTrans";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn expected_command_line() -> Option<String> {
    std::env::current_exe()
        .ok()
        .map(|exe| format!("\"{}\" --autostart", exe.display()))
}

fn read_registered_value() -> Option<(REG_VALUE_TYPE, String)> {
    unsafe {
        let subkey = to_wide_null(RUN_SUBKEY);
        let name = to_wide_null(VALUE_NAME);
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut size = 0u32;
        let query_len = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size),
        );
        let out = if query_len.is_ok() && size >= 2 {
            let mut buf = vec![0u8; size as usize];
            if RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr()),
                Some(&mut size),
            )
            .is_ok()
            {
                let u16s: Vec<u16> = buf[..size as usize]
                    .as_chunks::<2>().0.iter()
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let len = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
                Some((reg_type, String::from_utf16_lossy(&u16s[..len])))
            } else {
                None
            }
        } else {
            None
        };
        let _ = RegCloseKey(hkey);
        out
    }
}

pub fn is_enabled() -> bool {
    let Some((reg_type, val)) = read_registered_value() else {
        return false;
    };
    if reg_type != REG_SZ || val.trim().is_empty() {
        return false;
    }
    match expected_command_line() {
        Some(expected) => val.trim().eq_ignore_ascii_case(&expected),
        None => true,
    }
}

pub fn set_enabled(enabled: bool) -> bool {
    unsafe {
        let subkey = to_wide_null(RUN_SUBKEY);
        let name = to_wide_null(VALUE_NAME);
        let mut hkey = Default::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            None,
            Default::default(),
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return false;
        }
        let ok = if enabled {
            if let Some(val) = expected_command_line() {
                let wide = to_wide_null(&val);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            true
        };
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn sync(desired: bool) {
    if desired {
        if !is_enabled() {
            let _ = set_enabled(true);
        }
    } else if read_registered_value().is_some() {
        let _ = set_enabled(false);
    }
}

pub fn is_autostart_launch() -> bool {
    std::env::args().any(|a| a.eq_ignore_ascii_case("--autostart"))
}
