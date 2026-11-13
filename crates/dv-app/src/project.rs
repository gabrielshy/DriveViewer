//! The Project screen's model: a project's files split into folder groups, paged, with the
//! shoot's date range. Pure: no threads, no disk.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use dv_scan::{FileEntry, FileKind, Project};

use crate::info::ProjectInfo;

/// Which screen is showing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Library,
    Project {
        serial: u32,
        path: PathBuf,
    },
    Starred,
    /// The Colors screen: search every drive's photos by color, and the collage tray.
    Colors,
    /// The Storage screen for the drive with `serial`.
    Storage {
        serial: u32,
    },
    /// The Settings screen: start with Windows, keep in tray, the thumbnail cache.
    Settings,
}

/// One folder of a project (or the files at its root), in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The label: the folder's name, `Edits`/`Files` for the project root, and
    /// `{name} (folder)` for a folder that shares the root group's label.
    pub name: String,
    /// True for the files at the project root.
    pub root: bool,
    /// Photos, raws and videos, the files the grid shows.
    pub files: Vec<FileEntry>,
    /// Files of `FileKind::Other` (sidecars, documents): counted, never shown as tiles.
    pub others: usize,
    /// Bytes of every file in the group, `others` included.
    pub bytes: u64,
    /// How many of `files` the screen shows (and has asked tiles for).
    pub shown: usize,
}

/// Tiles a group shows before "Show more".
pub const INITIAL_SHOWN: usize = 60;
/// Tiles each "Show more" adds.
pub const PAGE: usize = 120;

/// The open project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectModel {
    pub serial: u32,
    /// The project's path relative to the drive root: what identifies it across a re-plug
    /// that changes the drive letter.
    pub rel: PathBuf,
    /// The absolute path under the drive's current root, for display, Explorer and copying.
    pub path: PathBuf,
    pub name: String,
    pub bucket: String,
    pub groups: Vec<Group>,
    pub info: Option<ProjectInfo>,
    pub range: Option<(SystemTime, SystemTime)>,
}

/// Splits a project's files by the first folder under the project. Files at the project root
/// form the first group, named `Edits` when some folder holds raws (the root then holds the
/// exports) and `Files` otherwise. Folders follow: those with raws, then those with videos,
/// then the rest alphabetically. `root` is the drive root that `rel_path`s are relative to.
pub fn group_files(root: &Path, project: &Project) -> Vec<Group> {
    let prefix = project
        .path
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut root_files = Vec::new();
    let mut folders: Vec<(String, Vec<FileEntry>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for f in &project.files {
        let inner = f.rel_path.strip_prefix(&prefix).unwrap_or(&f.rel_path);
        let parts: Vec<&std::ffi::OsStr> = inner
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s),
                _ => None,
            })
            .collect();
        if parts.len() <= 1 {
            root_files.push(f.clone());
            continue;
        }
        let name = parts[0].to_string_lossy().into_owned();
        let i = *index.entry(name.clone()).or_insert_with(|| {
            folders.push((name, Vec::new()));
            folders.len() - 1
        });
        folders[i].1.push(f.clone());
    }
    let has = |files: &[FileEntry], k: FileKind| files.iter().any(|f| f.kind == k);
    let rank = |files: &[FileEntry]| {
        if has(files, FileKind::Raw) {
            0
        } else if has(files, FileKind::Video) {
            1
        } else {
            2
        }
    };
    folders.sort_by(|a, b| {
        rank(&a.1)
            .cmp(&rank(&b.1))
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            .then_with(|| a.0.cmp(&b.0))
    });
    let any_raw_folder = folders.iter().any(|(_, files)| has(files, FileKind::Raw));
    let mut groups = Vec::with_capacity(folders.len() + 1);
    let root_label = if any_raw_folder { "Edits" } else { "Files" };
    if !root_files.is_empty() {
        groups.push(make_group(root_label.to_string(), true, root_files));
    }
    let has_root = !groups.is_empty();
    groups.extend(folders.into_iter().map(|(n, f)| {
        let label = if has_root && n.eq_ignore_ascii_case(root_label) {
            format!("{n} (folder)")
        } else {
            n
        };
        make_group(label, false, f)
    }));
    groups
}

fn make_group(name: String, root: bool, all: Vec<FileEntry>) -> Group {
    let bytes = all.iter().map(|f| f.size).sum();
    let (mut files, others): (Vec<FileEntry>, Vec<FileEntry>) =
        all.into_iter().partition(|f| f.kind != FileKind::Other);
    files.sort_by(by_time_then_path);
    Group {
        name,
        root,
        bytes,
        others: others.len(),
        shown: files.len().min(INITIAL_SHOWN),
        files,
    }
}

/// Carries each old group's `shown` over to the new group with the same name, clamped to the
/// new group's size (a group that shrank shows what is left; a new group keeps its default).
pub fn carry_shown(old: &[Group], new: &mut [Group]) {
    for g in new.iter_mut() {
        if let Some(o) = old.iter().find(|o| o.name == g.name) {
            g.shown = o.shown.min(g.files.len()).max(g.shown.min(g.files.len()));
        }
    }
}

fn by_time_then_path(a: &FileEntry, b: &FileEntry) -> Ordering {
    a.modified
        .cmp(&b.modified)
        .then_with(|| a.rel_path.cmp(&b.rel_path))
}

/// Shows `PAGE` more of the group, up to all of it.
pub fn show_more(group: &mut Group) {
    group.shown = (group.shown + PAGE).min(group.files.len());
}

/// Earliest and latest modification time over photos, raws and videos. The mtime is when the
/// file was last written (often the card copy), not when it was shot; EXIF capture times
/// replace it later.
pub fn shot_range(files: &[FileEntry]) -> Option<(SystemTime, SystemTime)> {
    let mut times = files
        .iter()
        .filter(|f| matches!(f.kind, FileKind::Photo | FileKind::Raw | FileKind::Video))
        .map(|f| f.modified);
    let first = times.next()?;
    Some(times.fold((first, first), |(lo, hi), t| (lo.min(t), hi.max(t))))
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The machine's current offset from UTC in seconds (east positive), read once and cached.
/// On Windows it comes from `GetTimeZoneInformation`, with the daylight or standard bias the
/// zone is in right now; elsewhere, and when the call fails, it is 0 (UTC). One offset serves
/// every date, so a shoot from the other side of a DST change can be an hour off; the label
/// only shows days, so that only matters within an hour of midnight.
pub fn local_offset_seconds() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(read_local_offset)
}

#[cfg(windows)]
fn read_local_offset() -> i64 {
    use windows_sys::Win32::System::Time::{
        GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION,
    };
    // `TIME_ZONE_ID_STANDARD` and `TIME_ZONE_ID_DAYLIGHT` live in another windows-sys module.
    const STANDARD: u32 = 1;
    const DAYLIGHT: u32 = 2;
    let mut tz = TIME_ZONE_INFORMATION::default();
    // SAFETY: `tz` is a valid, writable TIME_ZONE_INFORMATION for the call's duration.
    let id = unsafe { GetTimeZoneInformation(&mut tz) };
    let bias = match id {
        TIME_ZONE_ID_INVALID => return 0,
        STANDARD => tz.Bias + tz.StandardBias,
        DAYLIGHT => tz.Bias + tz.DaylightBias,
        // TIME_ZONE_ID_UNKNOWN: the zone has no daylight saving; `Bias` is the whole story.
        _ => tz.Bias,
    };
    // Bias is minutes to add to local time to get UTC, so the offset is its negation.
    -i64::from(bias) * 60
}

#[cfg(not(windows))]
fn read_local_offset() -> i64 {
    0
}

/// `(year, month 1..=12, day 1..=31)` of a time, shifted by `offset` seconds east of UTC.
fn civil(t: SystemTime, offset: i64) -> (i64, u32, u32) {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    civil_with_offset(secs, offset)
}

/// `(year, month, day)` of `secs` since the Unix epoch, shifted by `offset` seconds.
fn civil_with_offset(secs: i64, offset: i64) -> (i64, u32, u32) {
    civil_from_days((secs + offset).div_euclid(86_400))
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// `Shot Oct 24, 2026`, `Shot Oct 24 to 25, 2026`, `Shot Oct 24 to Nov 2, 2026` or
/// `Shot Dec 30, 2025 to Jan 2, 2026`, in the machine's local time zone.
///
/// The range comes from `shot_range`, so these are file write times, not capture times: a
/// card copied a day later dates the shoot to the copy. Exact capture times come from EXIF in
/// a later milestone.
pub fn shot_label(range: (SystemTime, SystemTime)) -> String {
    shot_label_with_offset(range, local_offset_seconds())
}

fn shot_label_with_offset(range: (SystemTime, SystemTime), offset: i64) -> String {
    let (y1, m1, d1) = civil(range.0, offset);
    let (y2, m2, d2) = civil(range.1, offset);
    let mon = |m: u32| MONTHS[(m - 1) as usize];
    if (y1, m1, d1) == (y2, m2, d2) {
        format!("Shot {} {d1}, {y1}", mon(m1))
    } else if (y1, m1) == (y2, m2) {
        format!("Shot {} {d1} to {d2}, {y1}", mon(m1))
    } else if y1 == y2 {
        format!("Shot {} {d1} to {} {d2}, {y1}", mon(m1), mon(m2))
    } else {
        format!("Shot {} {d1}, {y1} to {} {d2}, {y2}", mon(m1), mon(m2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(rel: &str, kind: FileKind, secs: u64) -> FileEntry {
        FileEntry {
            rel_path: PathBuf::from(rel),
            size: 10,
            modified: UNIX_EPOCH + Duration::from_secs(secs),
            kind,
        }
    }

    fn project(files: Vec<FileEntry>) -> Project {
        Project {
            name: "P".into(),
            path: PathBuf::from("F:\\Client Work\\P"),
            date: None,
            stats: Default::default(),
            files,
        }
    }

    #[test]
    fn groups_root_raw_and_video_folders() {
        let p = project(vec![
            entry("Client Work\\P\\Video\\c.MP4", FileKind::Video, 3),
            entry("Client Work\\P\\a.jpg", FileKind::Photo, 1),
            entry("Client Work\\P\\RAW\\r1.ARW", FileKind::Raw, 2),
        ]);
        let groups = group_files(Path::new("F:\\"), &p);
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Edits", "RAW", "Video"]);
        assert!(groups.iter().all(|g| g.files.len() == 1 && g.bytes == 10));
        assert_eq!(
            groups[0].files[0].rel_path,
            PathBuf::from("Client Work\\P\\a.jpg")
        );
    }

    #[test]
    fn root_only_project_is_one_files_group() {
        let p = project(vec![
            entry("Client Work\\P\\b.jpg", FileKind::Photo, 2),
            entry("Client Work\\P\\a.jpg", FileKind::Photo, 2),
        ]);
        let groups = group_files(Path::new("F:\\"), &p);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "Files");
        assert_eq!(
            groups[0].files[0].rel_path,
            PathBuf::from("Client Work\\P\\a.jpg")
        );
    }

    #[test]
    fn a_folder_named_like_the_root_group_is_labelled_as_a_folder() {
        let p = project(vec![
            entry("Client Work\\P\\a.jpg", FileKind::Photo, 1),
            entry("Client Work\\P\\RAW\\r1.ARW", FileKind::Raw, 2),
            entry("Client Work\\P\\Edits\\e.jpg", FileKind::Photo, 3),
        ]);
        let groups = group_files(Path::new("F:\\"), &p);
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Edits", "RAW", "Edits (folder)"]);
        assert!(groups[0].root && !groups[2].root);
        // Without root files there is no clash, so the folder keeps its own name.
        let p = project(vec![entry(
            "Client Work\\P\\Files\\x.jpg",
            FileKind::Photo,
            1,
        )]);
        assert_eq!(group_files(Path::new("F:\\"), &p)[0].name, "Files");
    }

    #[test]
    fn other_files_are_counted_not_shown() {
        let p = project(vec![
            entry("Client Work\\P\\a.jpg", FileKind::Photo, 1),
            entry("Client Work\\P\\a.xmp", FileKind::Other, 1),
            entry("Client Work\\P\\notes.txt", FileKind::Other, 1),
        ]);
        let g = &group_files(Path::new("F:\\"), &p)[0];
        assert_eq!(g.files.len(), 1);
        assert_eq!(g.others, 2);
        assert_eq!(g.bytes, 30);
        assert_eq!(g.shown, 1);
    }

    #[test]
    fn carry_shown_keeps_paging_by_name_and_clamps() {
        let files = |n: u64| -> Vec<FileEntry> {
            (0..n)
                .map(|i| entry(&format!("Client Work\\P\\f{i:03}.jpg"), FileKind::Photo, i))
                .collect()
        };
        let mut old = group_files(Path::new("F:\\"), &project(files(300)));
        show_more(&mut old[0]);
        assert_eq!(old[0].shown, 180);
        let mut new = group_files(Path::new("F:\\"), &project(files(299)));
        carry_shown(&old, &mut new);
        assert_eq!(new[0].shown, 180);
        let mut small = group_files(Path::new("F:\\"), &project(files(100)));
        carry_shown(&old, &mut small);
        assert_eq!(small[0].shown, 100);
    }

    #[test]
    fn other_folders_sort_alphabetically_after_raw_and_video() {
        let p = project(vec![
            entry("Client Work\\P\\zeta\\x.jpg", FileKind::Photo, 1),
            entry("Client Work\\P\\Alpha\\x.jpg", FileKind::Photo, 1),
            entry("Client Work\\P\\Clips\\x.mov", FileKind::Video, 1),
            entry("Client Work\\P\\beta\\x.jpg", FileKind::Photo, 1),
        ]);
        let groups = group_files(Path::new("F:\\"), &p);
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Clips", "Alpha", "beta", "zeta"]);
    }

    #[test]
    fn shown_caps_at_sixty_and_show_more_reaches_the_end() {
        let files = (0..100)
            .map(|i| entry(&format!("Client Work\\P\\f{i:03}.jpg"), FileKind::Photo, i))
            .collect();
        let mut groups = group_files(Path::new("F:\\"), &project(files));
        assert_eq!(groups[0].shown, 60);
        show_more(&mut groups[0]);
        assert_eq!(groups[0].shown, 100);
        show_more(&mut groups[0]);
        assert_eq!(groups[0].shown, 100);
    }

    #[test]
    fn shot_range_spans_media_only() {
        let files = vec![
            entry("a.xmp", FileKind::Other, 1),
            entry("b.jpg", FileKind::Photo, 5),
            entry("c.ARW", FileKind::Raw, 3),
            entry("d.MP4", FileKind::Video, 9),
        ];
        let (lo, hi) = shot_range(&files).unwrap();
        assert_eq!(lo, UNIX_EPOCH + Duration::from_secs(3));
        assert_eq!(hi, UNIX_EPOCH + Duration::from_secs(9));
        assert_eq!(shot_range(&files[..1]), None);
    }

    /// Noon UTC on a civil date (the inverse of `civil_from_days`, for the tests only).
    fn day(y: i64, m: u32, d: u32) -> SystemTime {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
        let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        UNIX_EPOCH + Duration::from_secs((days * 86_400 + 43_200) as u64)
    }

    #[test]
    fn civil_round_trips() {
        assert_eq!(civil(UNIX_EPOCH, 0), (1970, 1, 1));
        assert_eq!(civil(day(2026, 10, 24), 0), (2026, 10, 24));
        assert_eq!(civil(day(2024, 2, 29), 0), (2024, 2, 29));
        assert_eq!(civil(day(2000, 3, 1), 0), (2000, 3, 1));
    }

    #[test]
    fn shot_labels() {
        let a = day(2026, 10, 24);
        assert_eq!(shot_label_with_offset((a, a), 0), "Shot Oct 24, 2026");
        assert_eq!(
            shot_label_with_offset((a, day(2026, 10, 25)), 0),
            "Shot Oct 24 to 25, 2026"
        );
        assert_eq!(
            shot_label_with_offset((a, day(2026, 11, 2)), 0),
            "Shot Oct 24 to Nov 2, 2026"
        );
        assert_eq!(
            shot_label_with_offset((day(2025, 12, 30), day(2026, 1, 2)), 0),
            "Shot Dec 30, 2025 to Jan 2, 2026"
        );
    }

    /// Fixed instants with known dates, independent of the algorithm and its test inverse.
    #[test]
    fn known_unix_times_map_to_known_dates() {
        // 2024-02-29 12:00:00 UTC.
        assert_eq!(civil_with_offset(1_709_208_000, 0), (2024, 2, 29));
        // 2000-02-29 00:00:00 UTC.
        assert_eq!(civil_with_offset(951_782_400, 0), (2000, 2, 29));
        assert_eq!(civil_with_offset(951_782_399, 0), (2000, 2, 28));
        assert_eq!(civil_with_offset(0, 0), (1970, 1, 1));
    }

    #[test]
    fn offset_moves_the_date_across_midnight() {
        // 2000-02-29 00:00 UTC is still Feb 28 at UTC-5 and Feb 29 at UTC+9.
        assert_eq!(civil_with_offset(951_782_400, -5 * 3600), (2000, 2, 28));
        assert_eq!(civil_with_offset(951_782_400, 9 * 3600), (2000, 2, 29));
        // The epoch is Dec 31, 1969 west of Greenwich.
        assert_eq!(civil_with_offset(0, -3600), (1969, 12, 31));
    }

    #[test]
    fn local_offset_is_a_whole_number_of_minutes_within_a_day() {
        let o = local_offset_seconds();
        assert_eq!(o % 60, 0);
        assert!(o.abs() <= 14 * 3600, "offset {o}");
        eprintln!("local offset seconds: {o}");
    }
}
