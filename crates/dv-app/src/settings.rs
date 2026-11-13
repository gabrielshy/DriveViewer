//! Persisted settings and the Start-with-Windows registry value.

use std::io;
use std::path::Path;

/// The Run value name the app registers under.
pub const RUN_VALUE_NAME: &str = "DriveViewer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Start with Windows (a Run value that launches the app with `--background`).
    pub autostart: bool,
    /// Closing the window keeps the app running in the tray.
    pub keep_in_tray: bool,
    /// The preview cache's size cap in GB.
    pub cache_cap_gb: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            autostart: false,
            keep_in_tray: true,
            cache_cap_gb: 4,
        }
    }
}

impl Settings {
    /// The `(key, value)` rows the `settings` table stores.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("autostart", self.autostart.to_string()),
            ("keep_in_tray", self.keep_in_tray.to_string()),
            ("cache_cap_gb", self.cache_cap_gb.to_string()),
        ]
    }

    /// Settings from stored rows; a missing or unreadable value keeps its default.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Settings {
        let mut s = Settings::default();
        for (k, v) in pairs {
            match k {
                "autostart" => s.autostart = v.parse().unwrap_or(s.autostart),
                "keep_in_tray" => s.keep_in_tray = v.parse().unwrap_or(s.keep_in_tray),
                // A cap of 0 would evict every unplugged drive's previews after each scan.
                "cache_cap_gb" => s.cache_cap_gb = v.parse().unwrap_or(s.cache_cap_gb).max(1),
                _ => {}
            }
        }
        s
    }
}

/// The Run value's data: the quoted executable and the `--background` flag.
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

/// The per-user Run key.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Registers or removes the app's Run value for the current user, pointing at this executable.
/// The real registry writer: only `main` hands it to the app (`install_autostart_writer`).
pub fn set_autostart(on: bool) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    set_autostart_in(RUN_KEY, RUN_VALUE_NAME, &exe, on)
}

/// The app's Run value data, `None` when absent.
pub fn autostart_value() -> Option<String> {
    imp::get(RUN_KEY, RUN_VALUE_NAME)
}

/// `set_autostart` for any key under HKCU and any value name; tests use a throwaway key.
pub fn set_autostart_in(key: &str, name: &str, exe: &Path, on: bool) -> io::Result<()> {
    imp::set(key, name, &run_value(exe), on)
}

pub fn autostart_value_in(key: &str, name: &str) -> Option<String> {
    imp::get(key, name)
}

#[cfg(windows)]
mod imp {
    use std::io;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn check(code: u32) -> io::Result<()> {
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    fn open(key: &str, access: u32) -> io::Result<HKEY> {
        let key = wide(key);
        let mut h: HKEY = std::ptr::null_mut();
        // SAFETY: `key` is NUL-terminated and outlives the call; `h` is a valid out pointer.
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                std::ptr::null(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        check(rc)?;
        Ok(h)
    }

    pub fn set(key: &str, name: &str, data: &str, on: bool) -> io::Result<()> {
        let h = open(key, KEY_SET_VALUE)?;
        let n = wide(name);
        let result = if on {
            let d = wide(data);
            // SAFETY: `h` is open; `d` holds `len * 2` bytes of NUL-terminated UTF-16.
            check(unsafe {
                RegSetValueExW(
                    h,
                    n.as_ptr(),
                    0,
                    REG_SZ,
                    d.as_ptr().cast::<u8>(),
                    (d.len() * 2) as u32,
                )
            })
        } else {
            // SAFETY: `h` is open and `n` is NUL-terminated.
            let rc = unsafe { RegDeleteValueW(h, n.as_ptr()) };
            // Removing a value that is not there is already the wanted state.
            if rc == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                check(rc)
            }
        };
        // SAFETY: `h` came from `RegCreateKeyExW` above.
        unsafe { RegCloseKey(h) };
        result
    }

    /// Test cleanup: deletes `key` under HKCU with everything below it.
    #[cfg(test)]
    pub fn delete_tree(key: &str) {
        let k = wide(key);
        // SAFETY: `k` is NUL-terminated and outlives the call.
        unsafe {
            windows_sys::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr())
        };
    }

    /// The value's data, `None` when absent.
    pub fn get(key: &str, name: &str) -> Option<String> {
        let h = open(key, KEY_QUERY_VALUE).ok()?;
        let n = wide(name);
        let mut bytes: u32 = 0;
        // SAFETY: a null data pointer asks only for the size.
        let rc = unsafe {
            RegQueryValueExW(
                h,
                n.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        let out = if rc == ERROR_SUCCESS {
            let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
            // SAFETY: `buf` has at least `bytes` bytes.
            let rc = unsafe {
                RegQueryValueExW(
                    h,
                    n.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    buf.as_mut_ptr().cast::<u8>(),
                    &mut bytes,
                )
            };
            (rc == ERROR_SUCCESS).then(|| {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                String::from_utf16_lossy(&buf[..end])
            })
        } else {
            None
        };
        // SAFETY: `h` came from `RegCreateKeyExW` above.
        unsafe { RegCloseKey(h) };
        out
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;

    pub fn set(_: &str, _: &str, _: &str, _: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Start with Windows is Windows-only",
        ))
    }

    pub fn get(_: &str, _: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn defaults_are_off_tray_on_four_gb() {
        assert_eq!(
            Settings::default(),
            Settings {
                autostart: false,
                keep_in_tray: true,
                cache_cap_gb: 4
            }
        );
    }

    #[test]
    fn pairs_round_trip() {
        let s = Settings {
            autostart: true,
            keep_in_tray: false,
            cache_cap_gb: 12,
        };
        let pairs = s.to_pairs();
        let back = Settings::from_pairs(pairs.iter().map(|(k, v)| (*k, v.as_str())));
        assert_eq!(back, s);
    }

    #[test]
    fn missing_or_garbled_pairs_keep_defaults() {
        let s = Settings::from_pairs([("autostart", "maybe"), ("cache_cap_gb", "8"), ("zzz", "1")]);
        assert_eq!(
            s,
            Settings {
                autostart: false,
                keep_in_tray: true,
                cache_cap_gb: 8
            }
        );
    }

    #[test]
    fn run_value_quotes_the_path_and_adds_the_flag() {
        let exe = PathBuf::from(r"C:\Program Files\Drive Viewer\driveviewer.exe");
        assert_eq!(
            run_value(&exe),
            r#""C:\Program Files\Drive Viewer\driveviewer.exe" --background"#
        );
    }

    #[test]
    fn a_zero_cap_from_the_database_becomes_one_gb() {
        assert_eq!(
            Settings::from_pairs([("cache_cap_gb", "0")]).cache_cap_gb,
            1
        );
    }

    #[cfg(windows)]
    #[test]
    fn autostart_registers_and_removes_a_value_in_a_throwaway_key() {
        // Never the real Run key: a killed test run leaves nothing that starts at login.
        let root = format!(r"Software\DriveViewerTest-{}", std::process::id());
        let key = format!(r"{root}\Run");
        assert_ne!(key, RUN_KEY);
        let exe = PathBuf::from(r"C:\Test Dir\dv.exe");
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                imp::delete_tree(&self.0);
            }
        }
        let _guard = Cleanup(root.clone());
        assert_eq!(autostart_value_in(&key, RUN_VALUE_NAME), None);
        set_autostart_in(&key, RUN_VALUE_NAME, &exe, true).unwrap();
        assert_eq!(
            autostart_value_in(&key, RUN_VALUE_NAME).as_deref(),
            Some(r#""C:\Test Dir\dv.exe" --background"#)
        );
        set_autostart_in(&key, RUN_VALUE_NAME, &exe, false).unwrap();
        assert_eq!(autostart_value_in(&key, RUN_VALUE_NAME), None);
        // Removing again is not an error.
        set_autostart_in(&key, RUN_VALUE_NAME, &exe, false).unwrap();
    }
}
