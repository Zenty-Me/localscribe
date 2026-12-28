use std::path::Path;

use localscribe_protocol::{AppError, AppResult, ErrorCode, Stage};
use sha2::{Digest, Sha256};

pub const WAKE_CLASS: &str = "LocalScribeWakeClass";
pub const WM_APP_WAKE: u32 = 0x8000;

pub fn normalize_data_dir(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let trimmed = raw.trim_end_matches('\\');
    let key = if trimmed.is_empty() { &raw } else { trimmed };
    #[cfg(windows)]
    {
        key.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        key.to_string()
    }
}

pub fn wake_window_name(data_dir: &Path) -> String {
    let normalized = normalize_data_dir(data_dir);
    let digest = Sha256::digest(normalized.as_bytes());
    let hash = hex::encode(&digest[..8]);
    format!("LocalScribe.Wake.{hash}")
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::HBRUSH;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowW,
        GetWindowThreadProcessId, HCURSOR, HICON, HWND_MESSAGE, PostMessageW, RegisterClassW,
        WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    static WAKE_APP: OnceLock<tauri::AppHandle> = OnceLock::new();
    static WAKE_WINDOW: OnceLock<usize> = OnceLock::new();

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wake_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_APP_WAKE {
            if let Some(app) = WAKE_APP.get() {
                crate::open_main(app.clone());
            }
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn find_window(window_name: &str) -> Option<HWND> {
        let class = wide(WAKE_CLASS);
        let name = wide(window_name);
        unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR(name.as_ptr())).ok() }
    }

    pub fn notify_existing(data_dir: &Path, wake: bool) -> bool {
        let Some(hwnd) = find_window(&wake_window_name(data_dir)) else {
            return false;
        };
        if wake {
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid != 0 {
                let _ = unsafe { AllowSetForegroundWindow(pid) };
            }
            let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0)) };
        }
        true
    }

    pub fn create_wake_window(app_handle: tauri::AppHandle, data_dir: &Path) -> AppResult<()> {
        let window_name = wake_window_name(data_dir);
        if let Some(previous) = WAKE_WINDOW.get().copied() {
            if previous != 0 {
                return Ok(());
            }
        }
        let class = wide(WAKE_CLASS);
        let name = wide(&window_name);
        let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(|err| {
            AppError::new(
                ErrorCode::Internal,
                Stage::Bootstrap,
                format!("failed to get module handle for wake window: {err}"),
            )
        })?;
        let hinstance = HINSTANCE(module.0);
        let wnd_class = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(wake_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON(std::ptr::null_mut()),
            hCursor: HCURSOR(std::ptr::null_mut()),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class.as_ptr()),
        };
        let atom = unsafe { RegisterClassW(&wnd_class) };
        if atom == 0 {
            let last = unsafe { GetLastError() };
            if last != ERROR_CLASS_ALREADY_EXISTS {
                return Err(AppError::new(
                    ErrorCode::Internal,
                    Stage::Bootstrap,
                    format!("failed to register wake window class: {last:?}"),
                ));
            }
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR(name.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|err| {
            AppError::new(
                ErrorCode::Internal,
                Stage::Bootstrap,
                format!("failed to create wake window: {err}"),
            )
        })?;
        let _ = WAKE_APP.set(app_handle);
        let _ = WAKE_WINDOW.set(hwnd.0 as usize);
        Ok(())
    }
}

#[cfg(windows)]
pub use win::{create_wake_window, notify_existing};

#[cfg(not(windows))]
pub fn notify_existing(_data_dir: &Path, _wake: bool) -> bool {
    false
}

#[cfg(not(windows))]
pub fn create_wake_window(_app_handle: tauri::AppHandle, _data_dir: &Path) -> AppResult<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn wake_window_name_is_stable_across_path_spellings() {
        let a = PathBuf::from(r"D:\LocalScribe\data");
        let b = PathBuf::from("d:/localscribe/data/");
        assert_eq!(normalize_data_dir(&a), normalize_data_dir(&b));
        assert_eq!(wake_window_name(&a), wake_window_name(&b));
    }

    #[test]
    fn wake_window_name_has_expected_prefix_and_sixteen_hex_chars() {
        let name = wake_window_name(Path::new(r"D:\LocalScribe\data"));
        let hash = name
            .strip_prefix("LocalScribe.Wake.")
            .expect("wake window prefix");
        assert_eq!(hash.len(), 16);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(WAKE_CLASS, "LocalScribeWakeClass");
        assert_eq!(WM_APP_WAKE, 0x8000);
    }

    #[test]
    fn wake_window_name_differs_for_different_data_dirs() {
        assert_ne!(
            wake_window_name(Path::new(r"D:\LocalScribe\data")),
            wake_window_name(Path::new(r"D:\LocalScribe\data-2"))
        );
    }
}
