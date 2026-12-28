use std::path::Path;

use localscribe_protocol::{AppError, AppResult, ErrorCode, Stage};

#[cfg(windows)]
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "LocalScribe";

pub fn command_for_exe(exe: &Path, portable: bool) -> String {
    if portable {
        format!("\"{}\" --portable --autostart", exe.display())
    } else {
        format!("\"{}\" --autostart", exe.display())
    }
}

fn autostart_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::Internal, Stage::Ipc, message)
}

#[cfg(windows)]
mod windows_reg {
    use super::*;

    use std::io;
    use std::path::PathBuf;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

    fn read_command(key: &RegKey, value_name: &str) -> io::Result<Option<String>> {
        match key.get_value::<String, _>(value_name) {
            Ok(value) => Ok(Some(value)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn is_enabled_in(
        key: &RegKey,
        value_name: &str,
        expected: &str,
    ) -> io::Result<bool> {
        Ok(read_command(key, value_name)?.as_deref() == Some(expected))
    }

    pub(crate) fn set_enabled_in(
        key: &RegKey,
        value_name: &str,
        enabled: bool,
        expected: &str,
    ) -> io::Result<bool> {
        if enabled {
            key.set_value(value_name, &expected.to_string())?;
        } else {
            match key.delete_value(value_name) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        is_enabled_in(key, value_name, expected)
    }

    fn current_exe() -> AppResult<PathBuf> {
        std::env::current_exe()
            .map_err(|err| autostart_error(format!("failed to resolve current executable: {err}")))
    }

    pub fn get_autostart(portable: bool) -> AppResult<bool> {
        let expected = command_for_exe(&current_exe()?, portable);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = match hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ) {
            Ok(key) => key,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(autostart_error(format!(
                    "failed to open HKCU Run key: {err}"
                )));
            }
        };
        is_enabled_in(&key, VALUE_NAME, &expected).map_err(|err| {
            autostart_error(format!("failed to read autostart registry value: {err}"))
        })
    }

    pub fn set_autostart(enabled: bool, exe: &Path, portable: bool) -> AppResult<bool> {
        let expected = command_for_exe(exe, portable);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey_with_flags(RUN_KEY_PATH, KEY_READ | KEY_SET_VALUE)
            .map_err(|err| {
                autostart_error(format!("failed to open HKCU Run key for writing: {err}"))
            })?;
        set_enabled_in(&key, VALUE_NAME, enabled, &expected).map_err(|err| {
            autostart_error(format!("failed to update autostart registry value: {err}"))
        })
    }
}

#[cfg(windows)]
pub use windows_reg::{get_autostart, set_autostart};

#[cfg(not(windows))]
pub fn get_autostart(_portable: bool) -> AppResult<bool> {
    Ok(false)
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool, _exe: &Path, _portable: bool) -> AppResult<bool> {
    Err(autostart_error(
        "autostart is only supported on Windows",
    ))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use windows_reg::{is_enabled_in, set_enabled_in};

    #[test]
    fn command_format_includes_flags_only_for_portable() {
        let exe = Path::new(r"D:\LocalScribe\app\LocalScribe.exe");
        assert_eq!(
            command_for_exe(exe, false),
            r#""D:\LocalScribe\app\LocalScribe.exe" --autostart"#
        );
        assert_eq!(
            command_for_exe(exe, true),
            r#""D:\LocalScribe\app\LocalScribe.exe" --portable --autostart"#
        );
    }

    #[test]
    fn temp_registry_key_supports_read_write_delete() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let subkey = format!("Software\\LocalScribeTest_{}_{}", std::process::id(), stamp);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu.create_subkey(&subkey).expect("create temp key");
        let expected = r#""C:\Program Files\LocalScribe\LocalScribe.exe" --autostart"#;

        assert!(!is_enabled_in(&key, VALUE_NAME, expected).expect("initially disabled"));
        assert!(set_enabled_in(&key, VALUE_NAME, true, expected).expect("enable"));
        assert!(is_enabled_in(&key, VALUE_NAME, expected).expect("enabled"));
        assert!(!is_enabled_in(&key, VALUE_NAME, "other").expect("different command"));
        assert!(!set_enabled_in(&key, VALUE_NAME, false, expected).expect("disable"));
        assert!(!is_enabled_in(&key, VALUE_NAME, expected).expect("disabled"));
        assert!(
            !set_enabled_in(&key, VALUE_NAME, false, expected).expect("disable idempotent")
        );

        drop(key);
        hkcu.delete_subkey_all(&subkey).expect("cleanup temp key");
    }
}
