//! The Win32 calls cdeck makes that need `unsafe`: telling every window that the user's
//! environment changed, after `HKCU\Environment` was written, and counting a file's hard links
//! (std's `number_of_links` is unstable). The main crate forbids `unsafe` (rust/Cargo.toml), so
//! the calls live here, each whole in one function.
//!
//! Without it Explorer keeps the environment it started with and hands that to every new
//! terminal, so a PATH change is seen only after signing out.

#[cfg(windows)]
pub fn environment_changed() {
    // SAFETY: the documented broadcast (what `setx` does after its write): HWND_BROADCAST to
    // every top-level window, WM_SETTINGCHANGE with "Environment", a null-terminated wide string
    // that outlives the call, giving up on any window that does not answer within two seconds.
    unsafe {
        let parameter: Vec<u16> = "Environment\0".encode_utf16().collect();
        windows_sys::Win32::UI::WindowsAndMessaging::SendMessageTimeoutW(
            windows_sys::Win32::UI::WindowsAndMessaging::HWND_BROADCAST,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE,
            0,
            parameter.as_ptr() as isize,
            windows_sys::Win32::UI::WindowsAndMessaging::SMTO_ABORTIFHUNG,
            2000,
            std::ptr::null_mut(),
        );
    }
}

/// How many names (hard links) the file at `path` has; `None` when it cannot be opened or read.
#[cfg(windows)]
#[must_use]
pub fn link_count(path: &std::path::Path) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: `info` is plain data the call fills in; the handle is the open file's, valid for
    // the whole call because `file` outlives it.
    let (ok, info) = unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        let ok = GetFileInformationByHandle(file.as_raw_handle().cast(), &raw mut info);
        (ok, info)
    };
    (ok != 0).then_some(info.nNumberOfLinks)
}

/// Miri reads the call for undefined behaviour on any machine (`python3 scripts/proofs.py`).
/// It does not know the broadcast, so that one has no test.
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_file_counts_its_names_and_no_file_has_none() {
        let one = std::env::temp_dir().join(format!("cdeck-win-{}", std::process::id()));
        std::fs::write(&one, "x").unwrap();
        assert_eq!(link_count(&one), Some(1));
        std::fs::remove_file(&one).unwrap();
        assert_eq!(link_count(&one), None);
    }
}
