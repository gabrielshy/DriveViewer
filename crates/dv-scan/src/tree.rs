use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::date::{Date, date_in_name};
use crate::kind::{FileKind, kind_of};

/// Folders at a drive root that are the OS's, never the user's.
pub const SKIP_DIRS: [&str; 5] = [
    "$RECYCLE.BIN",
    "System Volume Information",
    ".Spotlight-V100",
    ".fseventsd",
    ".Trashes",
];

/// How often `scan` reports progress, in files.
const PROGRESS_EVERY: u64 = 500;

/// Progress also fires when this long has passed since the last emit, so a cold directory of
/// thousands of files still shows movement.
const PROGRESS_FLOOR: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub bytes: u64,
    pub photos: u64,
    pub raws: u64,
    pub videos: u64,
    pub others: u64,
}

/// One file under a project, with its path relative to the drive root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub rel_path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    pub kind: FileKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub date: Option<Date>,
    pub stats: Stats,
    pub files: Vec<FileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub name: String,
    pub path: PathBuf,
    pub projects: Vec<Project>,
    /// Files sitting directly in the bucket, not in a project folder.
    pub loose: Stats,
    /// The files counted in `loose`.
    pub loose_files: Vec<FileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    pub root: PathBuf,
    pub buckets: Vec<Bucket>,
    /// Files sitting at the drive root.
    pub loose: Stats,
    /// The files counted in `loose`.
    pub loose_files: Vec<FileEntry>,
    /// Topmost directories (relative to root) with no files anywhere beneath them.
    pub empty_dirs: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub files: u64,
    pub bytes: u64,
    /// Set when a whole bucket has just finished.
    pub bucket_done: Option<String>,
}

impl Stats {
    pub fn add(&mut self, kind: FileKind, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
        match kind {
            FileKind::Photo => self.photos += 1,
            FileKind::Raw => self.raws += 1,
            FileKind::Video => self.videos += 1,
            FileKind::Other => self.others += 1,
        }
    }

    pub fn merge(&mut self, other: &Stats) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.photos += other.photos;
        self.raws += other.raws;
        self.videos += other.videos;
        self.others += other.others;
    }
}

impl Bucket {
    pub fn stats(&self) -> Stats {
        let mut s = self.loose;
        for p in &self.projects {
            s.merge(&p.stats);
        }
        s
    }
}

impl Tree {
    pub fn stats(&self) -> Stats {
        let mut s = self.loose;
        for b in &self.buckets {
            s.merge(&b.stats());
        }
        s
    }
}

struct Walker<'a> {
    on_progress: &'a mut dyn FnMut(Progress),
    files: u64,
    bytes: u64,
    last_emit: Instant,
}

impl Walker<'_> {
    fn emit(&mut self) {
        self.last_emit = Instant::now();
        (self.on_progress)(Progress {
            files: self.files,
            bytes: self.bytes,
            bucket_done: None,
        });
    }

    fn tick(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
        if self.files.is_multiple_of(PROGRESS_EVERY) || self.last_emit.elapsed() >= PROGRESS_FLOOR {
            self.emit();
        }
    }

    fn bucket_done(&mut self, name: &str) {
        self.last_emit = Instant::now();
        (self.on_progress)(Progress {
            files: self.files,
            bytes: self.bytes,
            bucket_done: Some(name.to_string()),
        });
    }

    /// Counts files under `dir` into `stats` and appends a `FileEntry` for each to `out`.
    /// Returns false only when `dir` was read and holds no files anywhere beneath it; such a
    /// directory is left for the caller to record as empty (its empty descendants are not).
    fn walk(
        &mut self,
        root: &Path,
        dir: &Path,
        stats: &mut Stats,
        out: &mut Vec<FileEntry>,
        empty: &mut Vec<PathBuf>,
    ) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return true;
        };
        let mark = empty.len();
        let mut any = false;
        for entry in entries.flatten() {
            // Anything but a directory with no files beneath it makes `dir` non-empty, even an
            // entry that is skipped (a symlink or junction) or cannot be read: "Empty folders"
            // must never list a folder that holds something.
            let Ok(ft) = entry.file_type() else {
                any = true;
                continue;
            };
            if ft.is_symlink() {
                any = true;
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if self.walk(root, &path, stats, out, empty) {
                    any = true;
                } else {
                    empty.push(rel_to(root, &path));
                }
            } else if let Ok(meta) = entry.metadata() {
                any = true;
                let len = meta.len();
                let kind = kind_of(&path);
                stats.add(kind, len);
                out.push(FileEntry {
                    rel_path: rel_to(root, &path),
                    size: len,
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    kind,
                });
                self.tick(len);
            } else {
                any = true;
            }
        }
        if !any {
            empty.truncate(mark);
        }
        any
    }
}

fn rel_to(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

fn file_entry(root: &Path, path: &Path, meta: &fs::Metadata) -> FileEntry {
    FileEntry {
        rel_path: rel_to(root, path),
        size: meta.len(),
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        kind: kind_of(path),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Walks `root`: its directories become buckets, their directories become projects, and
/// everything below a project is counted into it. Calls `on_progress` every 500 files and
/// once per finished bucket. Fails only if `root` itself cannot be read.
pub fn scan(root: &Path, on_progress: &mut dyn FnMut(Progress)) -> io::Result<Tree> {
    let mut walker = Walker {
        on_progress,
        files: 0,
        bytes: 0,
        last_emit: Instant::now(),
    };
    let mut tree = Tree {
        root: root.to_path_buf(),
        buckets: Vec::new(),
        loose: Stats::default(),
        loose_files: Vec::new(),
        empty_dirs: Vec::new(),
    };

    let mut top: Vec<fs::DirEntry> = fs::read_dir(root)?.flatten().collect();
    top.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());

    for entry in top {
        let name = name_of(&entry.path());
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if !ft.is_dir() {
            if let Ok(meta) = entry.metadata() {
                tree.loose.add(kind_of(&entry.path()), meta.len());
                tree.loose_files
                    .push(file_entry(root, &entry.path(), &meta));
                walker.tick(meta.len());
            }
            continue;
        }

        let mut bucket = Bucket {
            name: name.clone(),
            path: entry.path(),
            projects: Vec::new(),
            loose: Stats::default(),
            loose_files: Vec::new(),
        };
        let mark = tree.empty_dirs.len();
        let mut bucket_any = false;
        let mut bucket_read = false;
        if let Ok(children) = fs::read_dir(&bucket.path) {
            bucket_read = true;
            for child in children.flatten() {
                // As in `walk`: a skipped or unreadable entry still makes the bucket non-empty.
                let Ok(cft) = child.file_type() else {
                    bucket_any = true;
                    continue;
                };
                if cft.is_symlink() {
                    bucket_any = true;
                    continue;
                }
                let cpath = child.path();
                if cft.is_dir() {
                    let mut stats = Stats::default();
                    let mut files = Vec::new();
                    if walker.walk(root, &cpath, &mut stats, &mut files, &mut tree.empty_dirs) {
                        bucket_any = true;
                    } else {
                        tree.empty_dirs.push(rel_to(root, &cpath));
                    }
                    let pname = name_of(&cpath);
                    bucket.projects.push(Project {
                        date: date_in_name(&pname),
                        name: pname,
                        path: cpath,
                        stats,
                        files,
                    });
                } else if let Ok(meta) = child.metadata() {
                    bucket_any = true;
                    bucket.loose.add(kind_of(&cpath), meta.len());
                    bucket.loose_files.push(file_entry(root, &cpath, &meta));
                    walker.tick(meta.len());
                } else {
                    bucket_any = true;
                }
            }
        }
        if bucket_read && !bucket_any {
            tree.empty_dirs.truncate(mark);
            tree.empty_dirs.push(rel_to(root, &bucket.path));
        }
        bucket.projects.sort_by(|a, b| match (a.date, b.date) {
            (Some(x), Some(y)) => y.cmp(&x),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        walker.bucket_done(&name);
        tree.buckets.push(bucket);
    }
    Ok(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn touch(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = File::create(path).unwrap();
        f.write_all(&vec![0u8; bytes]).unwrap();
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        touch(&r.join("READ ME.txt"), 97);
        touch(
            &r.join("Client Work/2026.10.24 Dance Night/edit-1.jpg"),
            1000,
        );
        touch(
            &r.join("Client Work/2026.10.24 Dance Night/RAW/FR1.ARW"),
            5000,
        );
        touch(
            &r.join("Client Work/2026.10.24 Dance Night/RAW/FR2.ARW"),
            5000,
        );
        touch(
            &r.join("Client Work/2026.10.24 Dance Night/Video/C1.MP4"),
            20000,
        );
        touch(&r.join("Client Work/2026.10.10 Marina Wedding/a.jpg"), 300);
        touch(&r.join("Client Work/MetroPowerlifting/b.jpg"), 300);
        touch(&r.join("Client Work/stray.jpg"), 10);
        touch(&r.join("Gym/2026.10.21 220kg Deadlift/C9.MP4"), 7000);
        touch(&r.join("$RECYCLE.BIN/S-1-5/junk.bin"), 999);
        touch(&r.join("System Volume Information/x.bin"), 999);
        dir
    }

    #[test]
    fn buckets_are_top_level_dirs_minus_system_ones() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let names: Vec<&str> = tree.buckets.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["Client Work", "Gym"]);
        assert_eq!(tree.loose.files, 1);
        assert_eq!(tree.loose.bytes, 97);
    }

    #[test]
    fn projects_carry_recursive_stats_and_dates() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let client = &tree.buckets[0];
        let dance = client
            .projects
            .iter()
            .find(|p| p.name == "2026.10.24 Dance Night")
            .unwrap();
        assert_eq!(
            dance.date,
            Some(Date {
                year: 2026,
                month: 10,
                day: 24
            })
        );
        assert_eq!(
            dance.stats,
            Stats {
                files: 4,
                bytes: 31000,
                photos: 1,
                raws: 2,
                videos: 1,
                others: 0
            }
        );
        assert_eq!(
            client.loose,
            Stats {
                files: 1,
                bytes: 10,
                photos: 1,
                raws: 0,
                videos: 0,
                others: 0
            }
        );
        assert_eq!(client.stats().files, 1 + 4 + 1 + 1);
    }

    #[test]
    fn projects_sort_newest_first_then_undated_by_name() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let names: Vec<&str> = tree.buckets[0]
            .projects
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "2026.10.24 Dance Night",
                "2026.10.10 Marina Wedding",
                "MetroPowerlifting"
            ]
        );
    }

    #[test]
    fn tree_stats_sum_everything_counted() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let all = tree.stats();
        assert_eq!(all.files, 9);
        assert_eq!(
            all.bytes,
            97 + 1000 + 5000 + 5000 + 20000 + 300 + 300 + 10 + 7000
        );
    }

    #[test]
    fn progress_reports_each_bucket_done() {
        let dir = fixture();
        let mut done = Vec::new();
        scan(dir.path(), &mut |p| {
            if let Some(b) = p.bucket_done {
                done.push(b);
            }
        })
        .unwrap();
        assert_eq!(done, vec!["Client Work".to_string(), "Gym".to_string()]);
    }

    #[test]
    fn missing_root_is_an_error() {
        let err = scan(Path::new("Z:/definitely/not/here"), &mut |_| {});
        assert!(err.is_err());
    }

    #[test]
    fn projects_list_their_files_with_relative_paths() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        let dance = tree.buckets[0]
            .projects
            .iter()
            .find(|p| p.name == "2026.10.24 Dance Night")
            .unwrap();
        let mut rel: Vec<String> = dance
            .files
            .iter()
            .map(|f| f.rel_path.to_string_lossy().replace('/', "\\"))
            .collect();
        rel.sort();
        assert_eq!(
            rel,
            vec![
                "Client Work\\2026.10.24 Dance Night\\RAW\\FR1.ARW",
                "Client Work\\2026.10.24 Dance Night\\RAW\\FR2.ARW",
                "Client Work\\2026.10.24 Dance Night\\Video\\C1.MP4",
                "Client Work\\2026.10.24 Dance Night\\edit-1.jpg",
            ]
        );
        let raw = dance
            .files
            .iter()
            .find(|f| f.rel_path.ends_with("FR1.ARW"))
            .unwrap();
        assert_eq!(raw.size, 5000);
        assert_eq!(raw.kind, FileKind::Raw);
        assert!(raw.modified > std::time::UNIX_EPOCH);
    }

    #[test]
    fn empty_dirs_are_topmost_and_skip_system_dirs() {
        let dir = fixture();
        let r = dir.path();
        fs::create_dir_all(r.join("Client Work/2026.10.10 Marina Wedding/Empty/Deeper")).unwrap();
        fs::create_dir_all(r.join("Gym/Nothing")).unwrap();
        fs::create_dir_all(r.join("Ghost Bucket/Sub")).unwrap();
        fs::create_dir_all(r.join("$RECYCLE.BIN/empty")).unwrap();
        let tree = scan(r, &mut |_| {}).unwrap();
        let mut got: Vec<String> = tree
            .empty_dirs
            .iter()
            .map(|p| p.to_string_lossy().replace('/', "\\"))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                r"Client Work\2026.10.10 Marina Wedding\Empty",
                "Ghost Bucket",
                r"Gym\Nothing",
            ]
        );
    }

    #[test]
    fn a_folder_holding_only_a_junction_is_not_empty() {
        let dir = fixture();
        let r = dir.path();
        // Backslashes throughout: `mklink` rejects forward slashes.
        let target = r.join("Gym\\2026.10.21 220kg Deadlift");
        for link in ["Gym\\Linked\\Only", "Linked Bucket\\Only"] {
            fs::create_dir_all(r.join(link).parent().unwrap()).unwrap();
            // A junction needs no privilege, unlike a symlink; the scan skips both.
            let ok = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(r.join(link))
                .arg(&target)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "mklink /J {link}");
        }
        let tree = scan(r, &mut |_| {}).unwrap();
        assert!(
            tree.empty_dirs.is_empty(),
            "a junction is content: {:?}",
            tree.empty_dirs
        );
    }

    #[test]
    fn loose_files_are_listed_at_root_and_bucket() {
        let dir = fixture();
        let tree = scan(dir.path(), &mut |_| {}).unwrap();
        assert_eq!(tree.loose_files.len(), 1);
        assert_eq!(tree.loose_files[0].rel_path, PathBuf::from("READ ME.txt"));
        assert_eq!(tree.loose_files[0].size, 97);
        let client = &tree.buckets[0];
        assert_eq!(client.loose_files.len(), 1);
        assert!(client.loose_files[0].rel_path.ends_with("stray.jpg"));
    }

    #[test]
    fn progress_fires_on_a_time_floor_even_below_500_files() {
        let emits = std::cell::Cell::new(0);
        let mut walker = Walker {
            on_progress: &mut |_| emits.set(emits.get() + 1),
            files: 0,
            bytes: 0,
            last_emit: std::time::Instant::now() - std::time::Duration::from_secs(1),
        };
        walker.tick(1);
        assert_eq!(
            emits.get(),
            1,
            "stale last_emit forces an emit on the first tick"
        );
        walker.tick(1);
        assert_eq!(emits.get(), 1, "a fresh emit holds the next tick back");
    }
}
