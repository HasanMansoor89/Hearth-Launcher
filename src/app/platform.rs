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

/// Writes plain Unicode text to the Windows clipboard (`CF_UNICODETEXT`).
#[cfg(windows)]
pub fn write_clipboard_text(text: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: Standard Win32 clipboard ownership sequence; `GlobalAlloc` buffer is sized
    // for `wide` including null terminator and freed only if `SetClipboardData` fails.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return false;
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem) as *mut u16;
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);

        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            GlobalFree(hmem);
        }
        CloseClipboard();
        ok
    }
}

#[cfg(not(windows))]
pub fn write_clipboard_text(_text: &str) -> bool {
    false
}

/// Validates that `url` uses `https://` and opens it in the default Windows browser.
pub fn open_https_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") || trimmed.chars().any(char::is_whitespace) {
        return Err(format!("Refused to open non-HTTPS URL: {trimmed}"));
    }

    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let target: Vec<u16> = OsStr::new(trimmed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `op` and `target` are valid null-terminated UTF-16 strings for `ShellExecuteW`.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (rc as isize) <= 32 {
            return Err(format!(
                "ShellExecuteW failed opening browser (code {})",
                rc as isize
            ));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        Err(String::from("Browser launch is supported on Windows only."))
    }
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

/// Binds the embedded `.ico` resource (#1 from `build.rs`) to both the window class
/// (`GCLP_HICON` / `GCLP_HICONSM`) and `WM_SETICON` for sharp native taskbar/Alt+Tab icons.
#[cfg(windows)]
pub fn apply_embedded_window_icons(hwnd_raw: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GCLP_HICON, GCLP_HICONSM, GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
        LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, SetClassLongPtrW, WM_SETICON,
    };

    if hwnd_raw == 0 {
        return;
    }

    let hwnd = hwnd_raw as HWND;
    // SAFETY: Passing null to `GetModuleHandleW` retrieves the current `.exe` module handle,
    // ordinal `1` is the icon embedded by `winres` in `build.rs`, and `hwnd` is a live window.
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        if hinst.is_null() {
            return;
        }
        let big_cx = GetSystemMetrics(SM_CXICON).max(32);
        let sm_cx = GetSystemMetrics(SM_CXSMICON).max(16);
        // `MAKEINTRESOURCEW(1)` encodes ordinal 1 in the low 16 bits of a PCWSTR.
        let icon_res_id = std::ptr::without_provenance::<u16>(1);
        let hicon_big = LoadImageW(hinst, icon_res_id, IMAGE_ICON, big_cx, big_cx, LR_SHARED);
        let hicon_small = LoadImageW(hinst, icon_res_id, IMAGE_ICON, sm_cx, sm_cx, LR_SHARED);

        if !hicon_big.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICON, hicon_big as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, hicon_big as isize);
        }
        if !hicon_small.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICONSM, hicon_small as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, hicon_small as isize);
        }
    }
}

#[cfg(not(windows))]
pub fn apply_embedded_window_icons(_hwnd_raw: isize) {}

/// Returns total installed physical RAM in MiB, when available.
#[cfg(windows)]
pub fn total_physical_memory_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is zero-initialized with `dwLength` set to exact struct size.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return None;
    }
    Some(status.ullTotalPhys / (1024 * 1024))
}

#[cfg(not(windows))]
pub fn total_physical_memory_mb() -> Option<u64> {
    None
}

/// Returns the PID owning the currently focused foreground window, if any.
#[cfg(windows)]
pub fn foreground_process_id() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };

    // SAFETY: Win32 window handle query; returns null if no foreground window exists.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0_u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (pid != 0).then_some(pid)
    }
}

#[cfg(not(windows))]
pub fn foreground_process_id() -> Option<u32> {
    None
}

/// Adjusts CPU priority and Windows 11 EcoQoS execution-speed throttling for a game process.
#[cfg(windows)]
pub fn set_process_background_throttled(pid: u32, throttled: bool) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION, ProcessPowerThrottling,
        SetPriorityClass, SetProcessInformation,
    };

    // SAFETY: Opens a process handle with `PROCESS_SET_INFORMATION` only, applies priority/EcoQoS,
    // and closes the handle before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }

        let priority = if throttled {
            BELOW_NORMAL_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        let prio_ok = SetPriorityClass(handle, priority) != 0;

        let power_state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if throttled {
                PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            } else {
                0
            },
        };
        let _ = SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            (&raw const power_state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );

        CloseHandle(handle);
        prio_ok
    }
}

#[cfg(not(windows))]
pub fn set_process_background_throttled(_pid: u32, _throttled: bool) -> bool {
    false
}

/// Terminates a running process by PID (`TerminateProcess`), returning true if succeeded.
#[cfg(windows)]
pub fn terminate_process(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    // SAFETY: Opens the target PID with `PROCESS_TERMINATE`, terminates it, and closes handle.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let ok = TerminateProcess(handle, 1) != 0;
        CloseHandle(handle);
        ok
    }
}

#[cfg(not(windows))]
pub fn terminate_process(_pid: u32) -> bool {
    false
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

    #[test]
    fn open_https_url_rejects_non_https_schemes() {
        assert!(open_https_url("http://example.com").is_err());
        assert!(open_https_url("file:///C:/Windows/cmd.exe").is_err());
        assert!(open_https_url("https://www.microsoft.com/link bad").is_err());
    }
}
