//! The collage: an ordered set of files gathered from any drive, to drag out together or copy
//! as paths. Pure: no threads, no disk.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use dv_cache::path_key;

use crate::state::{ScanStatus, State};

/// Files in the order they were added; a file is in it at most once (paths compared
/// case-insensitively). Each item keeps its size from when it was added, so the tray's byte
/// count never walks a drive tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Collage {
    items: Vec<(u32, PathBuf)>,
    sizes: Vec<u64>,
    /// `(serial, path_key)` of every item, so `contains` (asked per tile per frame) is O(1).
    keys: HashSet<(u32, String)>,
}

impl Collage {
    pub fn new() -> Collage {
        Collage::default()
    }

    /// Adds the file at the end; false when it is already in.
    pub fn add(&mut self, serial: u32, rel_path: &Path, size: u64) -> bool {
        if !self.keys.insert((serial, path_key(rel_path))) {
            return false;
        }
        self.items.push((serial, rel_path.to_path_buf()));
        self.sizes.push(size);
        true
    }

    /// False when the file was not in.
    pub fn remove(&mut self, serial: u32, rel_path: &Path) -> bool {
        let key = path_key(rel_path);
        if !self.keys.remove(&(serial, key.clone())) {
            return false;
        }
        if let Some(i) = self
            .items
            .iter()
            .position(|(s, p)| *s == serial && path_key(p) == key)
        {
            self.items.remove(i);
            self.sizes.remove(i);
        }
        true
    }

    /// Adds the file, or removes it when it is in. True when it is in afterwards.
    pub fn toggle(&mut self, serial: u32, rel_path: &Path, size: u64) -> bool {
        if self.remove(serial, rel_path) {
            false
        } else {
            self.add(serial, rel_path, size)
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.sizes.clear();
        self.keys.clear();
    }

    pub fn contains(&self, serial: u32, rel_path: &Path) -> bool {
        self.keys.contains(&(serial, path_key(rel_path)))
    }

    /// Items on connected drives (the ones `bytes` and `absolute_paths` count).
    pub fn online_count(&self, s: &State) -> usize {
        self.items
            .iter()
            .filter(|(serial, _)| s.is_connected(*serial))
            .count()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// `(serial, drive-relative path)` per item, in order.
    pub fn items(&self) -> &[(u32, PathBuf)] {
        &self.items
    }

    /// Total size of the items on connected drives: the bytes a drag would hand over.
    pub fn bytes(&self, s: &State) -> u64 {
        self.items
            .iter()
            .zip(&self.sizes)
            .filter(|((serial, _), _)| s.is_connected(*serial))
            .map(|(_, size)| *size)
            .sum()
    }

    /// Absolute paths of the items on connected drives, in order: the drive's live root
    /// joined with the relative path. Items on a disconnected or unknown drive are skipped.
    pub fn absolute_paths(&self, s: &State) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter_map(|(serial, rel)| live_path(s, *serial, rel))
            .collect()
    }
}

/// The absolute path of `rel_path` on the drive with `serial` under its live letter, or `None`
/// when that drive is unknown or disconnected.
pub fn live_path(s: &State, serial: u32, rel_path: &Path) -> Option<PathBuf> {
    s.drives
        .iter()
        .find(|d| d.drive.serial == serial && d.status != ScanStatus::Disconnected)
        .map(|d| d.drive.root().join(rel_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_toggle_keep_order_and_ignore_case() {
        let mut c = Collage::new();
        assert!(c.is_empty());
        assert!(c.add(1, Path::new("A\\x.jpg"), 10));
        assert!(c.add(1, Path::new("A\\y.jpg"), 20));
        assert!(c.add(2, Path::new("A\\x.jpg"), 30));
        assert!(!c.add(1, Path::new("a\\X.JPG"), 99), "already in, any case");
        assert_eq!(c.len(), 3);
        assert!(c.contains(1, Path::new("a\\x.jpg")));
        assert!(!c.toggle(1, Path::new("A\\y.jpg"), 20), "toggled out");
        assert!(c.toggle(1, Path::new("A\\z.jpg"), 5), "toggled in");
        let order: Vec<_> = c.items().iter().map(|(s, p)| (*s, p.clone())).collect();
        assert_eq!(
            order,
            [
                (1, PathBuf::from("A\\x.jpg")),
                (2, PathBuf::from("A\\x.jpg")),
                (1, PathBuf::from("A\\z.jpg")),
            ]
        );
        assert!(c.remove(2, Path::new("A\\X.jpg")));
        assert!(!c.remove(2, Path::new("A\\X.jpg")));
        c.clear();
        assert_eq!(c.len(), 0);
    }
}
