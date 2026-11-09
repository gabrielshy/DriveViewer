use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

use crate::Drive;

// Lives under Win32_System_WindowsProgramming in windows-sys; the value is stable (winbase.h).
const DRIVE_REMOVABLE: u32 = 2;
// Same feature gate as above (windows-sys 0.61 keeps these under a feature we do not enable).
const DRIVE_FIXED: u32 = 3;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn system_letter() -> Option<char> {
    let mut buf = [0u16; 260];
    // SAFETY: buf is a valid, writable buffer of the length passed.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    from_wide(&buf)
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase())
}

fn drive_at(letter: char) -> Option<Drive> {
    let root = wide(&format!("{letter}:\\"));
    // SAFETY: root is a NUL-terminated UTF-16 string.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    // Network, CD-ROM, unknown and no-root volumes are never listed: a mapped NAS would
    // otherwise be scanned recursively on launch.
    if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
        return None;
    }
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    let mut serial: u32 = 0;
    let mut max_len: u32 = 0;
    let mut flags: u32 = 0;
    // SAFETY: every pointer is to a live local of the stated length.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            &mut serial,
            &mut max_len,
            &mut flags,
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    if ok == 0 {
        // No medium (an empty card reader) or not ready: not a volume to show.
        return None;
    }
    let mut free: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    // SAFETY: as above.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, &mut total_free) };
    if ok == 0 {
        total = 0;
        total_free = 0;
    }
    Some(Drive {
        letter,
        label: from_wide(&label),
        serial,
        filesystem: from_wide(&fs),
        total_bytes: total,
        free_bytes: total_free,
        removable: kind == DRIVE_REMOVABLE,
    })
}

pub fn list() -> Vec<Drive> {
    // SAFETY: no arguments, returns a bitmask.
    let mask = unsafe { GetLogicalDrives() };
    // Suppress "There is no disk in the drive" critical-error dialogs while probing.
    let mut old: u32 = 0;
    // SAFETY: `old` is a live u32 the call writes the previous mode into.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut old) };
    let drives = (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| (b'A' + i as u8) as char)
        .filter_map(drive_at)
        .collect();
    // SAFETY: restores the mode saved above; a null previous-mode pointer is allowed.
    unsafe { SetThreadErrorMode(old, std::ptr::null_mut()) };
    drives
}
