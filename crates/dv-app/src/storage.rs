//! The Storage screen's model, per drive: the treemap layout, the largest projects, dump days
//! that overlap a project, duplicate groups and housekeeping flags. Duplicates come in two lists:
//! `checked` groups, whose files hashed equal by start, end and size (the only ones counted as
//! recoverable), and `unchecked` same-name same-size groups still waiting for hashes. Pure:
//! everything is computed from the tree in memory, so it may run on the UI thread.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use dv_scan::{
    Compare, DUMP_BUCKET, Date, DupGroup, FileEntry, Housekeeping, Overlap, Tree, dump_overlap,
    housekeeping, name_size_groups,
};

use crate::state::DriveView;

/// Cells under this share of the treemap's bytes are merged into one "N smaller" cell per
/// bucket (when at least two of them are).
pub const SMALL_SHARE: f64 = 0.01;

/// Projects listed under "Largest folders".
pub const LARGEST: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapCell {
    pub bucket: String,
    /// The project's folder name; "N smaller" for the merged cell; `None` for the bucket's
    /// loose files.
    pub project: Option<String>,
    /// The project's path as in the tree; the bucket's path for the merged and loose cells.
    pub path: PathBuf,
    pub bytes: u64,
    /// Share of the column's bytes.
    pub share: f32,
    /// A Dump project holding a dump day that matches a project elsewhere.
    pub matched_dump: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapColumn {
    pub bucket: String,
    pub bytes: u64,
    /// Share of the treemap's bytes (every bucket; files at the drive root are left out).
    pub share: f32,
    pub cells: Vec<TreemapCell>,
}

fn share(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64) as f32
    }
}

/// `path` relative to `root` (the path itself when it is not under it).
fn rel(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Columns are buckets by bytes descending; cells are the bucket's projects (and its loose
/// files) by bytes descending. Cells under `SMALL_SHARE` of the whole treemap are merged into
/// one "N smaller" cell at the end of their column when there are two or more; a matched dump
/// cell is never merged, so it stays visible. A Dump project is `matched_dump` when it holds
/// (or is) a dump day in `overlaps`.
pub fn treemap(tree: &Tree, overlaps: &[Overlap]) -> Vec<TreemapColumn> {
    let total: u64 = tree.buckets.iter().map(|b| b.stats().bytes).sum();
    let days: Vec<PathBuf> = overlaps
        .iter()
        .map(|o| rel(&tree.root, &o.day.dir))
        .collect();
    let mut cols: Vec<TreemapColumn> = tree
        .buckets
        .iter()
        .map(|b| {
            let bytes = b.stats().bytes;
            let dump = b.name.eq_ignore_ascii_case(DUMP_BUCKET);
            let mut cells: Vec<TreemapCell> = b
                .projects
                .iter()
                .map(|p| {
                    let prel = rel(&tree.root, &p.path);
                    TreemapCell {
                        bucket: b.name.clone(),
                        project: Some(p.name.clone()),
                        path: p.path.clone(),
                        bytes: p.stats.bytes,
                        share: 0.0,
                        matched_dump: dump
                            && days
                                .iter()
                                .any(|d| d.starts_with(&prel) || prel.starts_with(d)),
                    }
                })
                .collect();
            if b.loose.bytes > 0 {
                cells.push(TreemapCell {
                    bucket: b.name.clone(),
                    project: None,
                    path: b.path.clone(),
                    bytes: b.loose.bytes,
                    share: 0.0,
                    matched_dump: false,
                });
            }
            cells.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
            let small =
                |c: &TreemapCell| !c.matched_dump && (c.bytes as f64) < total as f64 * SMALL_SHARE;
            let n_small = cells.iter().filter(|c| small(c)).count();
            if n_small >= 2 {
                let merged: u64 = cells.iter().filter(|c| small(c)).map(|c| c.bytes).sum();
                cells.retain(|c| !small(c));
                cells.push(TreemapCell {
                    bucket: b.name.clone(),
                    project: Some(format!("{n_small} smaller")),
                    path: b.path.clone(),
                    bytes: merged,
                    share: 0.0,
                    matched_dump: false,
                });
            }
            for c in &mut cells {
                c.share = share(c.bytes, bytes);
            }
            TreemapColumn {
                bucket: b.name.clone(),
                bytes,
                share: share(bytes, total),
                cells,
            }
        })
        .collect();
    cols.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.bucket.cmp(&b.bucket)));
    cols
}

/// The `LARGEST` projects on the drive, biggest first: (folder name, path as in the tree, bytes).
pub fn largest(tree: &Tree) -> Vec<(String, PathBuf, u64)> {
    let mut all: Vec<(String, PathBuf, u64)> = tree
        .buckets
        .iter()
        .flat_map(|b| &b.projects)
        .map(|p| (p.name.clone(), p.path.clone(), p.stats.bytes))
        .collect();
    all.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));
    all.truncate(LARGEST);
    all
}

/// The four Housekeeping lists, in the order the card shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HkKind {
    EmptyFolders,
    Sidecars,
    Loose,
    RawNoEdits,
}

impl HkKind {
    pub const ALL: [HkKind; 4] = [
        HkKind::EmptyFolders,
        HkKind::Sidecars,
        HkKind::Loose,
        HkKind::RawNoEdits,
    ];

    /// The key segment: `hk-{slug}`.
    pub fn slug(self) -> &'static str {
        match self {
            HkKind::EmptyFolders => "empty",
            HkKind::Sidecars => "sidecars",
            HkKind::Loose => "loose",
            HkKind::RawNoEdits => "raw",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HkKind::EmptyFolders => "Empty folders",
            HkKind::Sidecars => "Sidecar files with no media",
            HkKind::Loose => "Files outside any project",
            HkKind::RawNoEdits => "RAW with no edits",
        }
    }
}

#[derive(Clone, Debug)]
pub struct StorageModel {
    pub serial: u32,
    pub total: u64,
    pub used: u64,
    pub columns: Vec<TreemapColumn>,
    pub largest: Vec<(String, PathBuf, u64)>,
    pub overlaps: Vec<Overlap>,
    /// The Compare panel's result, for the dump day of that date.
    pub compare: Option<(Date, Compare)>,
    /// Groups whose files all hashed equal (start, end and size). The only groups counted as
    /// recoverable. Sorted by reclaimable bytes descending.
    pub checked: Vec<DupGroup>,
    /// Same-name same-size groups still waiting for their hashes, or with a member that could
    /// not be read. Never counted as recoverable. Sorted like `checked`. No file is in two
    /// groups across `checked` and `unchecked`.
    pub unchecked: Vec<DupGroup>,
    /// Candidate files not yet hashed.
    pub candidates_pending: usize,
    pub housekeeping: Housekeeping,
}

impl StorageModel {
    /// The model for a drive with a tree; `None` without one.
    pub fn build(drive: &DriveView) -> Option<StorageModel> {
        let tree = drive.tree.as_ref()?;
        let overlaps = dump_overlap(tree);
        Some(StorageModel {
            serial: drive.drive.serial,
            total: drive.drive.total_bytes,
            used: drive.drive.used_bytes(),
            columns: treemap(tree, &overlaps),
            largest: largest(tree),
            overlaps,
            compare: None,
            checked: Vec::new(),
            unchecked: name_size_groups(tree),
            candidates_pending: 0,
            housekeeping: housekeeping(tree),
        })
    }
}

/// The order `name_size_groups` uses: reclaimable descending, then size, then first path.
pub fn sort_groups(groups: &mut [DupGroup]) {
    groups.sort_by(|a, b| {
        b.reclaimable()
            .cmp(&a.reclaimable())
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.files[0].rel_path.cmp(&b.files[0].rel_path))
    });
}

impl StorageModel {
    /// Bytes freed by keeping one copy of every checked group. Unchecked groups never count.
    pub fn recoverable(&self) -> u64 {
        self.checked.iter().map(DupGroup::reclaimable).sum()
    }

    /// Every listed group, checked first.
    pub fn all_groups(&self) -> impl Iterator<Item = &DupGroup> {
        self.checked.iter().chain(self.unchecked.iter())
    }
}

/// The checked groups in one fully hashed candidate set: files with equal hashes, two or more
/// per group, paths sorted. Files whose hash failed (`None`) or is missing join no group.
pub fn checked_groups(
    set: &[FileEntry],
    hashes: &HashMap<PathBuf, Option<[u8; 32]>>,
) -> Vec<DupGroup> {
    let mut by_hash: HashMap<[u8; 32], Vec<FileEntry>> = HashMap::new();
    for f in set {
        if let Some(Some(h)) = hashes.get(&f.rel_path) {
            by_hash.entry(*h).or_default().push(f.clone());
        }
    }
    by_hash
        .into_values()
        .filter(|v| v.len() >= 2)
        .map(|mut files| {
            files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
            DupGroup {
                size: files[0].size,
                files,
                verified: true,
            }
        })
        .collect()
}

/// Applies the candidate sets in `completed` (fully hashed in `run`) to the model, in one pass:
/// their equal-hash groups join `checked`; every unchecked group loses the files that are now in
/// a checked group; an unchecked group whose files all lie in completed sets stays only while
/// two or more files remain and one of them could not be read (its hashes are known, so a group
/// of readable files that did not all match is refuted and removed). Both lists are re-sorted
/// once. Cost: one pass over the unchecked groups plus the completed sets' files.
pub(crate) fn settle(model: &mut StorageModel, run: &HashRun, completed: &[usize]) {
    if completed.is_empty() {
        return;
    }
    let fresh: Vec<DupGroup> = completed
        .iter()
        .flat_map(|&i| checked_groups(&run.sets[i], &run.results))
        .collect();
    let done: HashSet<usize> = completed.iter().copied().collect();
    {
        let in_checked: HashSet<&Path> = fresh
            .iter()
            .flat_map(|g| g.files.iter().map(|f| f.rel_path.as_path()))
            .collect();
        model.unchecked.retain_mut(|g| {
            let covered = g.files.iter().all(|f| {
                run.set_of
                    .get(&f.rel_path)
                    .is_some_and(|i| done.contains(i))
            });
            g.files
                .retain(|f| !in_checked.contains(f.rel_path.as_path()));
            let unreadable = g
                .files
                .iter()
                .any(|f| matches!(run.results.get(&f.rel_path), Some(None)));
            g.files.len() >= 2 && (!covered || unreadable)
        });
    }
    model.checked.extend(fresh);
    sort_groups(&mut model.checked);
    sort_groups(&mut model.unchecked);
}

/// What `HashRun::record` did with one result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// Unknown file, or already resolved.
    Ignored,
    /// Stored; its set still waits for other files.
    Stored,
    /// Stored, and it was the last open file of this set.
    Completed(usize),
}

/// One drive's hashing: the candidate sets submitted on its latest scan, and the result per
/// file as it lands.
#[derive(Debug)]
pub(crate) struct HashRun {
    pub sets: Vec<Vec<FileEntry>>,
    /// The candidate set each file belongs to (sets are per size, so a file is in one).
    pub set_of: HashMap<PathBuf, usize>,
    /// Files not yet resolved, per set.
    pub open: Vec<usize>,
    /// The hash per resolved file; `None` when hashing it failed.
    pub results: HashMap<PathBuf, Option<[u8; 32]>>,
    pub started: Instant,
}

impl HashRun {
    pub fn new(sets: Vec<Vec<FileEntry>>) -> HashRun {
        let mut set_of = HashMap::new();
        for (i, set) in sets.iter().enumerate() {
            for f in set {
                set_of.insert(f.rel_path.clone(), i);
            }
        }
        HashRun {
            open: sets.iter().map(Vec::len).collect(),
            sets,
            set_of,
            results: HashMap::new(),
            started: Instant::now(),
        }
    }

    /// Records one file's result (`None` when it could not be hashed).
    pub fn record(&mut self, rel_path: PathBuf, hash: Option<[u8; 32]>) -> Recorded {
        let Some(&set) = self.set_of.get(&rel_path) else {
            return Recorded::Ignored;
        };
        if self.results.contains_key(&rel_path) {
            return Recorded::Ignored;
        }
        self.results.insert(rel_path, hash);
        self.open[set] -= 1;
        if self.open[set] == 0 {
            Recorded::Completed(set)
        } else {
            Recorded::Stored
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_scan::{Bucket, DumpDay, FileKind, Project, Stats};

    fn file(rel: &str, size: u64) -> FileEntry {
        FileEntry {
            rel_path: PathBuf::from(rel),
            size,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Raw,
        }
    }

    fn project(bucket: &str, name: &str, bytes: u64) -> Project {
        Project {
            name: name.into(),
            path: PathBuf::from(format!("F:\\{bucket}\\{name}")),
            date: None,
            stats: Stats {
                files: 1,
                bytes,
                raws: 1,
                ..Stats::default()
            },
            files: vec![file(&format!("{bucket}\\{name}\\a.ARW"), bytes)],
        }
    }

    fn bucket(name: &str, projects: Vec<Project>, loose: u64) -> Bucket {
        Bucket {
            name: name.into(),
            path: PathBuf::from(format!("F:\\{name}")),
            projects,
            loose: Stats {
                files: u64::from(loose > 0),
                bytes: loose,
                ..Stats::default()
            },
            loose_files: Vec::new(),
        }
    }

    fn tree(buckets: Vec<Bucket>) -> Tree {
        Tree {
            root: PathBuf::from("F:\\"),
            buckets,
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        }
    }

    #[test]
    fn treemap_shares_sum_to_one_per_column_and_overall() {
        let t = tree(vec![
            bucket(
                "Gym",
                vec![project("Gym", "A", 300), project("Gym", "B", 100)],
                50,
            ),
            bucket("Client", vec![project("Client", "C", 600)], 0),
        ]);
        let cols = treemap(&t, &[]);
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[0].bucket, "Client", "biggest bucket first");
        assert_eq!(cols[1].bytes, 450);
        let overall: f32 = cols.iter().map(|c| c.share).sum();
        assert!((overall - 1.0).abs() < 1e-4, "overall {overall}");
        for c in &cols {
            let sum: f32 = c.cells.iter().map(|x| x.share).sum();
            assert!((sum - 1.0).abs() < 1e-4, "{} sums to {sum}", c.bucket);
        }
        let gym: Vec<Option<&str>> = cols[1].cells.iter().map(|c| c.project.as_deref()).collect();
        assert_eq!(
            gym,
            vec![Some("A"), Some("B"), None],
            "bytes descending, loose cell"
        );
    }

    #[test]
    fn small_projects_merge_into_one_cell_per_bucket() {
        // 1000 bytes in all; 9 and 5 are under 1 percent, 50 is not.
        let t = tree(vec![
            bucket(
                "Gym",
                vec![
                    project("Gym", "Big", 936),
                    project("Gym", "Mid", 50),
                    project("Gym", "Tiny", 9),
                    project("Gym", "Tinier", 5),
                ],
                0,
            ),
            // A lone small project is not merged.
            bucket("Other", vec![], 0),
        ]);
        let cols = treemap(&t, &[]);
        let gym = cols.iter().find(|c| c.bucket == "Gym").unwrap();
        let names: Vec<&str> = gym
            .cells
            .iter()
            .map(|c| c.project.as_deref().unwrap())
            .collect();
        assert_eq!(names, vec!["Big", "Mid", "2 smaller"]);
        assert_eq!(gym.cells[2].bytes, 14);
        assert_eq!(gym.cells[2].path, PathBuf::from("F:\\Gym"));

        let t = tree(vec![bucket(
            "Gym",
            vec![project("Gym", "Big", 995), project("Gym", "Tiny", 5)],
            0,
        )]);
        let names: Vec<String> = treemap(&t, &[])[0]
            .cells
            .iter()
            .map(|c| c.project.clone().unwrap())
            .collect();
        assert_eq!(names, vec!["Big", "Tiny"], "one small cell stays named");
    }

    #[test]
    fn a_matched_dump_day_marks_its_dump_project_and_is_never_merged() {
        let t = tree(vec![
            bucket(
                "Client",
                vec![project("Client", "2026.10.24 Shoot", 9_000)],
                0,
            ),
            bucket(
                "Dump",
                vec![project("Dump", "2026", 10), project("Dump", "2025", 20)],
                0,
            ),
        ]);
        let ov = Overlap {
            day: DumpDay {
                date: Date {
                    year: 2026,
                    month: 10,
                    day: 24,
                },
                dir: PathBuf::from("Dump\\2026\\2026-10-24"),
                files: Vec::new(),
                bytes: 10,
            },
            project_path: PathBuf::from("F:\\Client\\2026.10.24 Shoot"),
            project_name: "2026.10.24 Shoot".into(),
            bucket: "Client".into(),
        };
        let cols = treemap(&t, &[ov]);
        let dump = cols.iter().find(|c| c.bucket == "Dump").unwrap();
        let cell = |n: &str| {
            dump.cells
                .iter()
                .find(|c| c.project.as_deref() == Some(n))
                .unwrap()
        };
        assert!(cell("2026").matched_dump);
        assert!(!cell("2025").matched_dump, "only one small cell left, kept");
    }

    #[test]
    fn checked_groups_need_two_equal_hashes() {
        let set = vec![file("a.ARW", 5), file("b.ARW", 5), file("c.ARW", 5)];
        let mut run = HashRun::new(vec![set]);
        let rec = |run: &mut HashRun, p: &str, h: u8| run.record(PathBuf::from(p), Some([h; 32]));
        assert_eq!(rec(&mut run, "a.ARW", 1), Recorded::Stored);
        assert_eq!(rec(&mut run, "a.ARW", 1), Recorded::Ignored, "twice");
        assert_eq!(rec(&mut run, "zzz", 1), Recorded::Ignored, "unknown");
        assert_eq!(rec(&mut run, "b.ARW", 2), Recorded::Stored);
        assert_eq!(rec(&mut run, "c.ARW", 1), Recorded::Completed(0));
        let groups = checked_groups(&run.sets[0], &run.results);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].verified);
        let names: Vec<&Path> = groups[0]
            .files
            .iter()
            .map(|f| f.rel_path.as_path())
            .collect();
        assert_eq!(names, vec![Path::new("a.ARW"), Path::new("c.ARW")]);
    }

    fn group(files: &[&str], size: u64) -> DupGroup {
        DupGroup {
            size,
            files: files.iter().map(|f| file(f, size)).collect(),
            verified: false,
        }
    }

    /// A model holding only `unchecked`, as `StorageModel::build` leaves it.
    fn model(unchecked: Vec<DupGroup>) -> StorageModel {
        StorageModel {
            serial: 1,
            total: 0,
            used: 0,
            columns: Vec::new(),
            largest: Vec::new(),
            overlaps: Vec::new(),
            compare: None,
            checked: Vec::new(),
            unchecked,
            candidates_pending: 0,
            housekeeping: Housekeeping {
                empty_dirs: Vec::new(),
                orphan_sidecars: Vec::new(),
                loose_files: Vec::new(),
                raw_without_edits: Vec::new(),
            },
        }
    }

    /// Records `results` (path, hash; `None` for a failed read) and settles the completed sets.
    fn run_all(m: &mut StorageModel, sets: Vec<Vec<FileEntry>>, results: &[(&str, Option<u8>)]) {
        let mut run = HashRun::new(sets);
        let mut completed = Vec::new();
        for (p, h) in results {
            if let Recorded::Completed(i) = run.record(PathBuf::from(p), h.map(|b| [b; 32])) {
                completed.push(i);
            }
        }
        settle(m, &run, &completed);
    }

    fn assert_each_file_in_one_group(m: &StorageModel) {
        let mut seen = HashSet::new();
        for g in m.all_groups() {
            for f in &g.files {
                assert!(seen.insert(f.rel_path.clone()), "{:?} twice", f.rel_path);
            }
        }
    }

    #[test]
    fn a_same_name_pair_whose_hashes_differ_is_removed_and_not_counted() {
        let pair = group(&["x\\a.ARW", "y\\a.ARW"], 5);
        let mut m = model(vec![pair.clone()]);
        assert_eq!(m.recoverable(), 0, "unchecked never counts");
        run_all(
            &mut m,
            vec![pair.files.clone()],
            &[("x\\a.ARW", Some(1)), ("y\\a.ARW", Some(2))],
        );
        assert!(m.checked.is_empty());
        assert!(m.unchecked.is_empty(), "refuted: gone entirely");
        assert_eq!(m.recoverable(), 0);
    }

    #[test]
    fn a_group_of_three_with_two_matching_becomes_a_checked_pair() {
        let three = group(&["x\\a.ARW", "y\\a.ARW", "z\\a.ARW"], 5);
        let mut m = model(vec![three.clone()]);
        run_all(
            &mut m,
            vec![three.files.clone()],
            &[
                ("x\\a.ARW", Some(1)),
                ("y\\a.ARW", Some(2)),
                ("z\\a.ARW", Some(1)),
            ],
        );
        assert_eq!(m.checked.len(), 1);
        let names: Vec<&Path> = m.checked[0]
            .files
            .iter()
            .map(|f| f.rel_path.as_path())
            .collect();
        assert_eq!(names, vec![Path::new("x\\a.ARW"), Path::new("z\\a.ARW")]);
        assert!(m.unchecked.is_empty(), "the odd one leaves");
        assert_eq!(m.recoverable(), 5);
    }

    #[test]
    fn a_file_is_never_in_two_groups_and_only_checked_bytes_count() {
        // Same-name pair `a` plus a differently named `b` of the same size: `y\a` matches `b`,
        // `x\a` matches nothing. Another pair `c` of another size is still waiting.
        let a = group(&["x\\a.ARW", "y\\a.ARW"], 5);
        let c = group(&["p\\c.ARW", "q\\c.ARW"], 100);
        let mut m = model(vec![c.clone(), a]);
        let set5 = vec![file("b.ARW", 5), file("x\\a.ARW", 5), file("y\\a.ARW", 5)];
        let mut run = HashRun::new(vec![set5, c.files.clone()]);
        let mut completed = Vec::new();
        for (p, h) in [("b.ARW", 7u8), ("x\\a.ARW", 1), ("y\\a.ARW", 7)] {
            if let Recorded::Completed(i) = run.record(PathBuf::from(p), Some([h; 32])) {
                completed.push(i);
            }
        }
        run.record(PathBuf::from("p\\c.ARW"), Some([9; 32]));
        settle(&mut m, &run, &completed);
        assert_eq!(m.checked.len(), 1);
        let names: Vec<&Path> = m.checked[0]
            .files
            .iter()
            .map(|f| f.rel_path.as_path())
            .collect();
        assert_eq!(names, vec![Path::new("b.ARW"), Path::new("y\\a.ARW")]);
        assert_eq!(m.unchecked, vec![c], "still waiting for q\\c.ARW");
        assert_each_file_in_one_group(&m);
        assert_eq!(
            m.recoverable(),
            5,
            "the waiting 100-byte pair is not counted"
        );
    }

    #[test]
    fn an_unreadable_member_keeps_the_rest_unchecked() {
        let three = group(&["x\\a.ARW", "y\\a.ARW", "z\\a.ARW"], 5);
        let mut m = model(vec![three.clone()]);
        run_all(
            &mut m,
            vec![three.files.clone()],
            &[
                ("x\\a.ARW", Some(1)),
                ("y\\a.ARW", Some(2)),
                ("z\\a.ARW", None),
            ],
        );
        assert!(m.checked.is_empty());
        assert_eq!(
            m.unchecked.len(),
            1,
            "z could not be read: still a candidate"
        );
        assert_eq!(m.unchecked[0].files.len(), 3);
        assert_eq!(m.recoverable(), 0);

        // Two readable matching copies and one unreadable: the pair is checked, the
        // unreadable file alone is dropped.
        let mut m = model(vec![three.clone()]);
        run_all(
            &mut m,
            vec![three.files.clone()],
            &[
                ("x\\a.ARW", Some(1)),
                ("y\\a.ARW", Some(1)),
                ("z\\a.ARW", None),
            ],
        );
        assert_eq!(m.checked.len(), 1);
        assert!(m.unchecked.is_empty());
        assert_each_file_in_one_group(&m);
    }
}
