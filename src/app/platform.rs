//! Windows 11 platform verification and native startup guard (FR-01).

use thiserror::Error;

/// Minimum Windows build number corresponding to Windows 11 (21H2).
pub const WINDOWS_11_MIN_BUILD: u32 = 22_000;

/// Detected Windows version numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl WindowsVersion {
    /// Returns `true` when the OS version satisfies the Windows 11 baseline.
    pub const fn is_windows_11(self) -> bool {
        self.major > 10 || (self.major == 10 && self.build >= WINDOWS_11_MIN_BUILD)
    }
}

/// Platform compatibility errors checked before launching the GUI.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error(
        "This launcher supports Windows 11 only (detected OS build {major}.{minor}.{build}; Windows 10 and earlier are unsupported)."
    )]
    UnsupportedWindowsVersion { major: u32, minor: u32, build: u32 },
    #[error("This launcher supports Windows 11 only and cannot run on non-Windows platforms.")]
    NonWindowsPlatform,
    #[error("Unable to query the Windows operating system version.")]
    VersionQueryFailed,
}

/// Verifies that the host OS meets the Windows 11 minimum requirement.
pub fn verify_windows_11() -> Result<WindowsVersion, PlatformError> {
    let version = detect_windows_version()?;
    if !version.is_windows_11() {
        return Err(PlatformError::UnsupportedWindowsVersion {
            major: version.major,
            minor: version.minor,
            build: version.build,
        });
    }
    Ok(version)
}

#[cfg(windows)]
fn detect_windows_version() -> Result<WindowsVersion, PlatformError> {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

    let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;

    // SAFETY: `info` is zero-initialized with `dwOSVersionInfoSize` set to the
    // exact struct size required by `RtlGetVersion`.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status != 0 {
        return Err(PlatformError::VersionQueryFailed);
    }

    Ok(WindowsVersion {
        major: info.dwMajorVersion,
        minor: info.dwMinorVersion,
        build: info.dwBuildNumber,
    })
}

#[cfg(not(windows))]
fn detect_windows_version() -> Result<WindowsVersion, PlatformError> {
    Err(PlatformError::NonWindowsPlatform)
}

/// Displays a native modal message box when startup fails due to an unsupported OS.
#[cfg(windows)]
pub fn show_unsupported_platform_dialog(message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let title: Vec<u16> = OsStr::new("Unsupported Operating System")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let body: Vec<u16> = OsStr::new(message)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Both pointers are null-terminated UTF-16 buffers valid for the duration of the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
pub fn show_unsupported_platform_dialog(message: &str) {
    eprintln!("{message}");
}

/// Reads plain Unicode text from the Windows clipboard for Ctrl+V paste.
#[cfg(windows)]
pub fn read_clipboard_text() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;

    // SAFETY: Standard Win32 clipboard lock/unlock sequence; pointer is null-terminated UTF-16.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let text = if !handle.is_null() {
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                None
            } else {
                let mut len = 0_usize;
                while *ptr.add(len) != 0 && len < 4096 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let s = String::from_utf16_lossy(slice);
                GlobalUnlock(handle);
                Some(s)
            }
        } else {
            None
        };
        CloseClipboard();
        text
    }
}

#[cfg(not(windows))]
pub fn read_clipboard_text() -> Option<String> {
    None
}

/// Opens a native Windows folder selection dialog (must be called off the UI thread).
#[cfg(windows)]
pub fn pick_folder_dialog() -> Option<std::path::PathBuf> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.FolderBrowserDialog
$dlg.Description = 'Select an existing Minecraft directory (.minecraft or instance folder)'
$dlg.UseDescriptionForTitle = $true
$dlg.ShowNewFolderButton = $false
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {
    Write-Output $dlg.SelectedPath
}
"#;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-STA", "-Command", script])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let selected = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if selected.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(selected))
    }
}

#[cfg(not(windows))]
pub fn pick_folder_dialog() -> Option<std::path::PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_windows_10_builds() {
        let win10 = WindowsVersion {
            major: 10,
            minor: 0,
            build: 19_045,
        };
        assert!(!win10.is_windows_11());
    }

    #[test]
    fn accepts_windows_11_builds() {
        let win11_21h2 = WindowsVersion {
            major: 10,
            minor: 0,
            build: 22_000,
        };
        let win11_latest = WindowsVersion {
            major: 10,
            minor: 0,
            build: 26_300,
        };
        assert!(win11_21h2.is_windows_11());
        assert!(win11_latest.is_windows_11());
    }
}
