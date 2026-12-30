//! The Win32 calls cdeck makes that need `unsafe`: telling every window that the user's
//! environment changed, after `HKCU\Environment` was written, counting a file's hard links
//! (std's `number_of_links` is unstable), and reading the room on a disk, the memory and whether there
//! is a battery (std has no call for them). The main crate forbids `unsafe` (rust/Cargo.toml), so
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

/// The bytes of the disk that holds the folder `at`: what this user may use of it in all, and what is
/// left of that; `None` when the folder cannot be read.
#[cfg(windows)]
#[must_use]
pub fn disk_room(at: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let folder: Vec<u16> = at.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: `folder` is null-terminated and outlives the call, `free` and `total` are whole u64s
    // that the call fills in, and the total that is not asked for may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            folder.as_ptr(),
            &raw mut free,
            &raw mut total,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some((total, free))
}

/// The bytes of memory: all of it, and what a program could have now without another being paged out.
#[cfg(windows)]
#[must_use]
pub fn memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: `status` is plain data that says its own size, as the call demands, and is filled in by it.
    let (ok, status) = unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = u32::try_from(size_of::<MEMORYSTATUSEX>()).ok()?;
        let ok = GlobalMemoryStatusEx(&raw mut status);
        (ok, status)
    };
    (ok != 0).then_some((status.ullTotalPhys, status.ullAvailPhys))
}

/// Whether the machine has a battery. One that cannot tell counts as having none.
#[cfg(windows)]
#[must_use]
pub fn has_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    const NONE: u8 = 128;
    const UNKNOWN: u8 = 255;
    // SAFETY: `status` is plain data that the call fills in.
    let (ok, status) = unsafe {
        let mut status: SYSTEM_POWER_STATUS = std::mem::zeroed();
        let ok = GetSystemPowerStatus(&raw mut status);
        (ok, status)
    };
    ok != 0 && status.BatteryFlag != UNKNOWN && status.BatteryFlag & NONE == 0
}

/// Miri reads the call for undefined behaviour on any machine (`python3 scripts/proofs.py`).
/// It knows neither the broadcast nor the room: cdeck's own tests cover the second.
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
