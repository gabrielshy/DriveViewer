//! Lists the volumes attached to this machine. Windows only; other platforms see none.

use std::path::PathBuf;

#[cfg(windows)]
mod windows;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub label: String,
    pub serial: u32,
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Windows reports the drive type as removable. External SSDs often report as fixed, so
    /// callers must not rely on this alone.
    pub removable: bool,
}

impl Drive {
    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}:\\", self.letter))
    }

    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }
}

/// Every ready fixed or removable volume with a drive letter.
pub fn list() -> Vec<Drive> {
    #[cfg(windows)]
    {
        windows::list()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The letter Windows is installed on, `None` off Windows.
pub fn system_letter() -> Option<char> {
    #[cfg(windows)]
    {
        windows::system_letter()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Drives worth showing: not the system drive, and with a known capacity.
pub fn candidates() -> Vec<Drive> {
    let sys = system_letter();
    list()
        .into_iter()
        .filter(|d| Some(d.letter) != sys && d.total_bytes > 0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_letter_colon_backslash() {
        let d = Drive {
            letter: 'F',
            label: String::new(),
            serial: 1,
            filesystem: "exFAT".into(),
            total_bytes: 10,
            free_bytes: 4,
            removable: false,
        };
        assert_eq!(d.root(), PathBuf::from("F:\\"));
        assert_eq!(d.used_bytes(), 6);
    }

    #[cfg(windows)]
    #[test]
    fn the_system_drive_is_listed_with_capacity_and_serial() {
        let sys = system_letter().expect("Windows has a system drive");
        let drives = list();
        let c = drives
            .iter()
            .find(|d| d.letter == sys)
            .expect("system drive listed");
        assert!(c.total_bytes > 0);
        assert!(c.free_bytes <= c.total_bytes);
        assert_ne!(c.serial, 0);
        assert!(!c.filesystem.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn candidates_exclude_the_system_drive() {
        let sys = system_letter().unwrap();
        assert!(candidates().iter().all(|d| d.letter != sys));
    }
}
