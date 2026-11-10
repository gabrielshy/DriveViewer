use std::collections::HashSet;
use std::path::PathBuf;

use crate::kind::FileKind;
use crate::tree::FileEntry;

/// How many previews a contact sheet shows.
pub const PICKS: usize = 6;

/// The files a folder's contact sheet shows: photos, raws and videos. Starred files lead,
/// newest first; the rest of the slots sample the remaining files evenly across the shoot by
/// capture time, so six tiles span the day rather than its first six frames. Other files
/// (sidecars, documents) never appear.
pub fn contact_sheet_picks<'a>(
    files: &'a [FileEntry],
    starred: &HashSet<PathBuf>,
    n: usize,
) -> Vec<&'a FileEntry> {
    if n == 0 {
        return Vec::new();
    }
    let mut photos: Vec<&FileEntry> = files
        .iter()
        .filter(|f| matches!(f.kind, FileKind::Photo | FileKind::Raw | FileKind::Video))
        .collect();
    photos.sort_by(|a, b| {
        a.modified
            .cmp(&b.modified)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });

    let mut lead: Vec<&FileEntry> = photos
        .iter()
        .copied()
        .filter(|f| starred.contains(&f.rel_path))
        .collect();
    lead.reverse(); // newest starred first
    lead.truncate(n);

    let rest: Vec<&FileEntry> = photos
        .iter()
        .copied()
        .filter(|f| !starred.contains(&f.rel_path))
        .collect();
    let slots = n - lead.len();
    let mut picks = lead;
    picks.extend(sample_evenly(&rest, slots));
    picks
}

/// `k` items from `items` at evenly spaced positions, always including the first and last
/// when `k >= 2`. Returns everything when `k >= items.len()`.
fn sample_evenly<'a>(items: &[&'a FileEntry], k: usize) -> Vec<&'a FileEntry> {
    if k == 0 || items.is_empty() {
        return Vec::new();
    }
    if k >= items.len() {
        return items.to_vec();
    }
    if k == 1 {
        return vec![items[0]];
    }
    let last = items.len() - 1;
    (0..k).map(|i| items[(i * last).div_ceil(k - 1)]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn entry(name: &str, kind: FileKind, secs: u64) -> FileEntry {
        FileEntry {
            rel_path: PathBuf::from(name),
            size: 1,
            modified: UNIX_EPOCH + Duration::from_secs(secs),
            kind,
        }
    }

    fn names(picks: &[&FileEntry]) -> Vec<String> {
        picks
            .iter()
            .map(|f| f.rel_path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn fewer_photos_than_slots_returns_them_all_in_time_order() {
        let files = vec![
            entry("b.jpg", FileKind::Photo, 20),
            entry("a.arw", FileKind::Raw, 10),
        ];
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(names(&picks), vec!["a.arw", "b.jpg"]);
    }

    #[test]
    fn others_are_never_picked() {
        let files = vec![
            entry("c.mp4", FileKind::Video, 1),
            entry("x.xml", FileKind::Other, 2),
            entry("a.jpg", FileKind::Photo, 3),
        ];
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(
            names(&picks),
            vec!["c.mp4", "a.jpg"],
            "videos are picked, others are not"
        );
    }

    #[test]
    fn many_photos_are_sampled_evenly_across_the_shoot() {
        let files: Vec<FileEntry> = (0..100)
            .map(|i| entry(&format!("f{i:03}.arw"), FileKind::Raw, i))
            .collect();
        let picks = contact_sheet_picks(&files, &HashSet::new(), 6);
        assert_eq!(
            names(&picks),
            vec![
                "f000.arw", "f020.arw", "f040.arw", "f060.arw", "f080.arw", "f099.arw"
            ]
        );
    }

    #[test]
    fn starred_lead_newest_first_then_sampling_fills_the_rest() {
        let files: Vec<FileEntry> = (0..10)
            .map(|i| entry(&format!("f{i}.jpg"), FileKind::Photo, i))
            .collect();
        let starred: HashSet<PathBuf> = [PathBuf::from("f3.jpg"), PathBuf::from("f7.jpg")]
            .into_iter()
            .collect();
        let picks = contact_sheet_picks(&files, &starred, 4);
        assert_eq!(picks.len(), 4);
        assert_eq!(names(&picks)[..2], vec!["f7.jpg", "f3.jpg"]);
        assert!(!names(&picks)[2..].contains(&"f7.jpg".to_string()));
        assert!(!names(&picks)[2..].contains(&"f3.jpg".to_string()));
    }

    #[test]
    fn more_starred_than_slots_keeps_only_the_newest_starred() {
        let files: Vec<FileEntry> = (0..5)
            .map(|i| entry(&format!("f{i}.jpg"), FileKind::Photo, i))
            .collect();
        let starred: HashSet<PathBuf> = files.iter().map(|f| f.rel_path.clone()).collect();
        let picks = contact_sheet_picks(&files, &starred, 2);
        assert_eq!(names(&picks), vec!["f4.jpg", "f3.jpg"]);
    }

    #[test]
    fn zero_slots_or_no_files_is_empty() {
        assert!(contact_sheet_picks(&[], &HashSet::new(), 6).is_empty());
        let files = vec![entry("a.jpg", FileKind::Photo, 1)];
        assert!(contact_sheet_picks(&files, &HashSet::new(), 0).is_empty());
    }
}
