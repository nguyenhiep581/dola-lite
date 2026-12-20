//! Launch-at-login via the per-user `Run` registry key (Windows).
//! Replaces tauri-plugin-autostart. Non-Windows builds are no-ops so the
//! crate still compiles/tests on Linux CI.

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "DolaLite";

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn is_enabled() -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    use windows::core::PCWSTR;
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide(RUN_KEY).as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        )
        .ok()
        .is_err()
        {
            return false;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut size: u32 = 0;
        let found = RegQueryValueExW(
            key,
            PCWSTR(wide(VALUE_NAME).as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut size),
        )
        .ok()
        .is_ok()
            && size > 0;
        let _ = RegCloseKey(key);
        found
    }
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteValueW, RegSetValueExW,
    };
    use windows::core::PCWSTR;
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide(RUN_KEY).as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()
        .map_err(|e| format!("Không mở được registry Run key: {e}"))?;
        let result = if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| format!("Không xác định được đường dẫn exe: {e}"))?;
            let command = format!("\"{}\"", exe.display());
            let bytes: Vec<u8> = command
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect();
            RegSetValueExW(
                key,
                PCWSTR(wide(VALUE_NAME).as_ptr()),
                Some(0),
                REG_SZ,
                Some(&bytes),
            )
            .ok()
            .map_err(|e| format!("Không ghi được registry Run key: {e}"))
        } else {
            let status = RegDeleteValueW(key, PCWSTR(wide(VALUE_NAME).as_ptr()));
            // ERROR_SUCCESS (0) or ERROR_FILE_NOT_FOUND (2, already absent).
            if status.0 == 0 || status.0 == 2 {
                Ok(())
            } else {
                Err(format!(
                    "Không xóa được registry Run key (mã lỗi {}).",
                    status.0
                ))
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

#[cfg(not(windows))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool) -> Result<(), String> {
    Err("Khởi động cùng Windows chỉ hỗ trợ trên Windows.".to_owned())
}
