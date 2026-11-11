//! Pure analysis over a scanned `Tree`: dump days, overlap with projects, comparison, duplicate
//! candidates and housekeeping. No disk access.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::date::{Date, date_in_name};
use crate::tree::{FileEntry, Tree};

/// The bucket whose folders are card dumps.
pub const DUMP_BUCKET: &str = "Dump";

/// Files below this size are never reported as duplicates (tier 1).
const NAME_SIZE_FLOOR: u64 = 64 * 1024;

/// Same-size candidates below this size are not worth hashing (tier 2).
const SIZE_ONLY_FLOOR: u64 = 1024 * 1024;

const SIDECAR_EXTS: [&str; 4] = ["xml", "xmp", "thm", "lrf"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpDay {
    pub date: Date,
    pub dir: PathBuf,
    pub files: Vec<FileEntry>,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub day: DumpDay,
    pub project_path: PathBuf,
    pub project_name: String,
    pub bucket: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compare {
    pub matched: Vec<(FileEntry, FileEntry)>,
    pub matched_bytes: u64,
    pub dump_only: Vec<FileEntry>,
    pub project_only: Vec<FileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DupGroup {
    pub size: u64,
    pub files: Vec<FileEntry>,
    pub verified: bool,
}

impl DupGroup {
    /// Bytes freed by keeping one copy.
    pub fn reclaimable(&self) -> u64 {
        self.size * (self.files.len() as u64).saturating_sub(1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Housekeeping {
    pub empty_dirs: Vec<PathBuf>,
    pub orphan_sidecars: Vec<FileEntry>,
    pub loose_files: Vec<FileEntry>,
    pub raw_without_edits: Vec<(String, PathBuf)>,
}

fn is_dump(name: &str) -> bool {
    name.eq_ignore_ascii_case(DUMP_BUCKET)
}

fn file_name_lower(f: &FileEntry) -> String {
    f.rel_path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Every file the scan recorded: projects, bucket loose files and root loose files.
fn all_files(tree: &Tree) -> impl Iterator<Item = &FileEntry> {
    tree.buckets
        .iter()
        .flat_map(|b| {
            b.projects
                .iter()
                .flat_map(|p| p.files.iter())
                .chain(b.loose_files.iter())
        })
        .chain(tree.loose_files.iter())
}

/// The deepest directory component of `rel` (file name excluded) that starts with a date, and
/// the path up to and including it.
fn dated_dir(rel: &Path) -> Option<(Date, PathBuf)> {
    let comps: Vec<Component> = rel.parent()?.components().collect();
    for i in (0..comps.len()).rev() {
        let name = comps[i].as_os_str().to_string_lossy();
        if let Some(date) = date_in_name(&name) {
            let dir: PathBuf = comps[..=i].iter().collect();
            return Some((date, dir));
        }
    }
    None
}

/// Card-dump days: one entry per dated folder under the Dump bucket, newest first. Files with
/// no dated folder take their project's own date, or are skipped when it has none.
pub fn dump_days(tree: &Tree) -> Vec<DumpDay> {
    let mut days: BTreeMap<(Date, PathBuf), Vec<FileEntry>> = BTreeMap::new();
    for bucket in tree.buckets.iter().filter(|b| is_dump(&b.name)) {
        for project in &bucket.projects {
            for file in &project.files {
                let key = match dated_dir(&file.rel_path) {
                    Some(k) => k,
                    None => match project.date {
                        Some(d) => (d, project.path.clone()),
                        None => continue,
                    },
                };
                days.entry(key).or_default().push(file.clone());
            }
        }
    }
    let mut out: Vec<DumpDay> = days
        .into_iter()
        .map(|((date, dir), files)| DumpDay {
            date,
            dir,
            bytes: files.iter().map(|f| f.size).sum(),
            files,
        })
        .collect();
    out.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.dir.cmp(&b.dir)));
    out
}

/// Dump days that share a date with a dated project outside Dump, biggest first.
pub fn dump_overlap(tree: &Tree) -> Vec<Overlap> {
    let mut out = Vec::new();
    for day in dump_days(tree) {
        for bucket in tree.buckets.iter().filter(|b| !is_dump(&b.name)) {
            for project in &bucket.projects {
                if project.date == Some(day.date) {
                    out.push(Overlap {
                        day: day.clone(),
                        project_path: project.path.clone(),
                        project_name: project.name.clone(),
                        bucket: bucket.name.clone(),
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| {
        b.day
            .bytes
            .cmp(&a.day.bytes)
            .then_with(|| a.project_path.cmp(&b.project_path))
    });
    out
}

/// Pairs files by lowercase file name and equal size. Each project file matches at most once.
pub fn compare(day: &[FileEntry], project: &[FileEntry]) -> Compare {
    let mut pool: HashMap<(String, u64), Vec<usize>> = HashMap::new();
    for (i, f) in project.iter().enumerate() {
        pool.entry((file_name_lower(f), f.size))
            .or_default()
            .push(i);
    }
    for v in pool.values_mut() {
        v.reverse(); // pop() yields the earliest
    }
    let mut used = vec![false; project.len()];
    let mut matched = Vec::new();
    let mut dump_only = Vec::new();
    let mut matched_bytes = 0;
    for d in day {
        let hit = pool
            .get_mut(&(file_name_lower(d), d.size))
            .and_then(Vec::pop);
        match hit {
            Some(i) => {
                used[i] = true;
                matched_bytes += d.size;
                matched.push((d.clone(), project[i].clone()));
            }
            None => dump_only.push(d.clone()),
        }
    }
    let project_only = project
        .iter()
        .zip(&used)
        .filter(|(_, u)| !**u)
        .map(|(f, _)| f.clone())
        .collect();
    Compare {
        matched,
        matched_bytes,
        dump_only,
        project_only,
    }
}

/// Tier 1: files with the same lowercase name and size, anywhere on the drive. Unverified.
pub fn name_size_groups(tree: &Tree) -> Vec<DupGroup> {
    let mut map: HashMap<(String, u64), Vec<&FileEntry>> = HashMap::new();
    for f in all_files(tree).filter(|f| f.size >= NAME_SIZE_FLOOR) {
        map.entry((file_name_lower(f), f.size)).or_default().push(f);
    }
    let mut groups: Vec<DupGroup> = map
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .map(|((_, size), v)| {
            let mut files: Vec<FileEntry> = v.into_iter().cloned().collect();
            files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
            DupGroup {
                size,
                files,
                verified: false,
            }
        })
        .collect();
    groups.sort_by(|a, b| {
        b.reclaimable()
            .cmp(&a.reclaimable())
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.files[0].rel_path.cmp(&b.files[0].rel_path))
    });
    groups
}

/// The files to hash, one candidate set per size, paths sorted. A set holds every tier-1 file of
/// its size (same lowercase name and size as another file, at least 64 KiB) and, when the size
/// is at least 1 MiB and two or more names share it, every file of that size. Sets of fewer
/// than two files are dropped. Each file is in at most one set, and every tier-1 group lies
/// inside one set, so hashing can confirm or refute every name-and-size match.
pub fn hash_candidates(tree: &Tree) -> Vec<Vec<FileEntry>> {
    let mut by_size: HashMap<u64, Vec<&FileEntry>> = HashMap::new();
    for f in all_files(tree).filter(|f| f.size >= NAME_SIZE_FLOOR) {
        by_size.entry(f.size).or_default().push(f);
    }
    let mut groups: Vec<Vec<FileEntry>> = Vec::new();
    for (size, files) in by_size {
        if files.len() < 2 {
            continue;
        }
        let names: Vec<String> = files.iter().map(|f| file_name_lower(f)).collect();
        let mut count: HashMap<&str, usize> = HashMap::new();
        for n in &names {
            *count.entry(n.as_str()).or_default() += 1;
        }
        let size_only = size >= SIZE_ONLY_FLOOR && count.len() >= 2;
        let mut set: Vec<FileEntry> = files
            .iter()
            .zip(&names)
            .filter(|(_, n)| size_only || count[n.as_str()] >= 2)
            .map(|(f, _)| (*f).clone())
            .collect();
        if set.len() < 2 {
            continue;
        }
        set.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        groups.push(set);
    }
    groups.sort_by(|a, b| {
        b[0].size
            .cmp(&a[0].size)
            .then_with(|| a[0].rel_path.cmp(&b[0].rel_path))
    });
    groups
}

fn is_sidecar(f: &FileEntry) -> bool {
    f.rel_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SIDECAR_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn stem_lower(f: &FileEntry) -> String {
    f.rel_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Empty folders, sidecars whose media is gone, loose files, and raw-only projects.
pub fn housekeeping(tree: &Tree) -> Housekeeping {
    // Non-sidecar names per directory: stems and full lowercase names.
    let mut siblings: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for f in all_files(tree).filter(|f| !is_sidecar(f)) {
        let dir = f
            .rel_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let set = siblings.entry(dir).or_default();
        set.insert(stem_lower(f));
        set.insert(file_name_lower(f));
    }
    let mut orphan_sidecars: Vec<FileEntry> = all_files(tree)
        .filter(|f| is_sidecar(f))
        .filter(|f| {
            let dir = f
                .rel_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let stem = stem_lower(f);
            let trimmed = stem.strip_suffix("m01").filter(|s| !s.is_empty());
            let Some(names) = siblings.get(&dir) else {
                return true;
            };
            !(names.contains(&stem) || trimmed.is_some_and(|s| names.contains(s)))
        })
        .cloned()
        .collect();
    orphan_sidecars.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    let mut loose_files: Vec<FileEntry> = tree.loose_files.clone();
    for b in &tree.buckets {
        loose_files.extend(b.loose_files.iter().cloned());
    }

    let raw_without_edits = tree
        .buckets
        .iter()
        .flat_map(|b| b.projects.iter().map(move |p| (b, p)))
        .filter(|(_, p)| p.stats.raws > 0 && p.stats.photos == 0)
        .map(|(b, p)| (format!("{}/{}", b.name, p.name), p.path.clone()))
        .collect();

    Housekeeping {
        empty_dirs: tree.empty_dirs.clone(),
        orphan_sidecars,
        loose_files,
        raw_without_edits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kind::kind_of;
    use crate::tree::{Bucket, Project, Stats};
    use std::time::SystemTime;

    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date {
            year: y,
            month: m,
            day,
        }
    }

    fn f(rel: &str, size: u64) -> FileEntry {
        let rel_path: PathBuf = rel.split('\\').collect();
        FileEntry {
            kind: kind_of(&rel_path),
            rel_path,
            size,
            modified: SystemTime::UNIX_EPOCH,
        }
    }

    fn proj(bucket: &str, name: &str, files: Vec<FileEntry>) -> Project {
        let mut stats = Stats::default();
        for x in &files {
            stats.add(x.kind, x.size);
        }
        Project {
            name: name.to_string(),
            path: PathBuf::from(format!("{bucket}\\{name}")),
            date: date_in_name(name),
            stats,
            files,
        }
    }

    fn bucket(name: &str, projects: Vec<Project>, loose_files: Vec<FileEntry>) -> Bucket {
        let mut loose = Stats::default();
        for x in &loose_files {
            loose.add(x.kind, x.size);
        }
        Bucket {
            name: name.to_string(),
            path: PathBuf::from(name),
            projects,
            loose,
            loose_files,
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

    fn dump_tree() -> Tree {
        tree(vec![
            bucket(
                "Dump",
                vec![
                    proj(
                        "Dump",
                        "2026",
                        vec![f("Dump\\2026\\2026-08-14\\x.ARW", 100 * KB)],
                    ),
                    proj(
                        "Dump",
                        "CFEXPRESS BACKUP DUMP October 24",
                        vec![f("Dump\\CFEXPRESS BACKUP DUMP October 24\\y.MP4", 2 * MB)],
                    ),
                    proj(
                        "Dump",
                        "2025-10-05 Card",
                        vec![f("Dump\\2025-10-05 Card\\z.ARW", 50 * KB)],
                    ),
                ],
                vec![],
            ),
            bucket(
                "Kyra + Me",
                vec![proj(
                    "Kyra + Me",
                    "2026.08.14 Dauphin Island",
                    vec![f("Kyra + Me\\2026.08.14 Dauphin Island\\X.arw", 100 * KB)],
                )],
                vec![],
            ),
        ])
    }

    #[test]
    fn dump_days_use_deepest_dated_folder_and_skip_undated() {
        let days = dump_days(&dump_tree());
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].date, d(2026, 8, 14));
        assert_eq!(days[0].dir, PathBuf::from("Dump\\2026\\2026-08-14"));
        assert_eq!(days[0].bytes, 100 * KB);
        assert_eq!(days[1].date, d(2025, 10, 5));
        assert_eq!(days[1].dir, PathBuf::from("Dump\\2025-10-05 Card"));
    }

    #[test]
    fn dump_files_without_dated_folder_use_the_project_date() {
        let mut p = proj("Dump", "2024.01.02", vec![]);
        p.files.push(f("weird\\a.ARW", 10));
        let days = dump_days(&tree(vec![bucket("Dump", vec![p], vec![])]));
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].date, d(2024, 1, 2));
    }

    #[test]
    fn overlap_pairs_dump_day_with_same_date_project() {
        let o = dump_overlap(&dump_tree());
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].project_name, "2026.08.14 Dauphin Island");
        assert_eq!(o[0].bucket, "Kyra + Me");
        assert_eq!(o[0].day.date, d(2026, 8, 14));
    }

    #[test]
    fn overlap_sorts_by_day_bytes_descending_and_one_per_project() {
        let t = tree(vec![
            bucket(
                "Dump",
                vec![
                    proj("Dump", "2026-01-01", vec![f("Dump\\2026-01-01\\a.ARW", 10)]),
                    proj("Dump", "2026-02-02", vec![f("Dump\\2026-02-02\\b.ARW", 99)]),
                ],
                vec![],
            ),
            bucket(
                "Gym",
                vec![
                    proj("Gym", "2026.01.01 A", vec![]),
                    proj("Gym", "2026.02.02 B", vec![]),
                    proj("Gym", "2026.02.02 C", vec![]),
                ],
                vec![],
            ),
        ]);
        let o = dump_overlap(&t);
        let names: Vec<&str> = o.iter().map(|x| x.project_name.as_str()).collect();
        assert_eq!(names, vec!["2026.02.02 B", "2026.02.02 C", "2026.01.01 A"]);
    }

    #[test]
    fn compare_matches_by_lowercase_name_and_size() {
        let day = vec![f("D\\a.ARW", 10), f("D\\only.ARW", 5), f("D\\c.ARW", 7)];
        let project = vec![f("P\\A.arw", 10), f("P\\c.ARW", 8), f("P\\edit.jpg", 3)];
        let c = compare(&day, &project);
        assert_eq!(c.matched.len(), 1);
        assert_eq!(c.matched_bytes, 10);
        assert_eq!(c.dump_only.len(), 2);
        assert_eq!(c.project_only.len(), 2);
        assert!(
            c.project_only
                .iter()
                .any(|x| x.rel_path.ends_with("edit.jpg"))
        );
    }

    #[test]
    fn name_size_groups_cross_buckets_with_floor_and_order() {
        let big = 10 * MB;
        let t = Tree {
            loose_files: vec![f("loose.mp4", big)],
            ..tree(vec![
                bucket(
                    "A",
                    vec![proj(
                        "A",
                        "p1",
                        vec![
                            f("A\\p1\\one.arw", 30 * MB),
                            f("A\\p1\\tiny.txt", 1000),
                            f("A\\p1\\one.arw.bak", 1),
                        ],
                    )],
                    vec![f("A\\Loose.MP4", big)],
                ),
                bucket(
                    "Dump",
                    vec![proj(
                        "Dump",
                        "p2",
                        vec![
                            f("Dump\\p2\\ONE.ARW", 30 * MB),
                            f("Dump\\p2\\tiny.txt", 1000),
                            f("Dump\\p2\\loose.mp4", big),
                        ],
                    )],
                    vec![],
                ),
            ])
        };
        let g = name_size_groups(&t);
        assert_eq!(g.len(), 2, "tiny.txt is under the floor");
        assert_eq!(g[0].size, 30 * MB);
        assert_eq!(g[0].reclaimable(), 30 * MB);
        assert_eq!(g[1].size, big);
        assert_eq!(g[1].files.len(), 3);
        assert_eq!(g[1].reclaimable(), 2 * big);
        assert!(g.iter().all(|x| !x.verified));
        assert!(
            g[0].reclaimable() > g[1].reclaimable(),
            "30 MB beats 2 x 10 MB"
        );
    }

    #[test]
    fn name_size_groups_sorted_by_reclaimable_descending() {
        let t = tree(vec![bucket(
            "A",
            vec![proj(
                "A",
                "p",
                vec![
                    f("A\\p\\s1.arw", 100 * KB),
                    f("A\\p\\s2.arw", 100 * KB),
                    f("A\\p\\s3.arw", 100 * KB),
                    f("A\\p\\b1.arw", 150 * KB),
                    f("A\\p\\b2.arw", 150 * KB),
                ],
            )],
            vec![],
        )]);
        // Different names, so none group.
        assert!(name_size_groups(&t).is_empty());
        let t = tree(vec![bucket(
            "A",
            vec![
                proj(
                    "A",
                    "p",
                    vec![f("A\\p\\s.arw", 100 * KB), f("A\\p\\b.arw", 150 * KB)],
                ),
                proj(
                    "A",
                    "q",
                    vec![f("A\\q\\s.arw", 100 * KB), f("A\\q\\b.arw", 150 * KB)],
                ),
                proj("A", "r", vec![f("A\\r\\s.arw", 100 * KB)]),
            ],
            vec![],
        )]);
        let g = name_size_groups(&t);
        assert_eq!(g[0].size, 100 * KB, "two extra copies beat one");
        assert_eq!(g[1].size, 150 * KB);
    }

    #[test]
    fn hash_candidates_cover_every_tier_one_group_and_size_only_sets() {
        let t = tree(vec![bucket(
            "A",
            vec![
                proj(
                    "A",
                    "p",
                    vec![
                        f("A\\p\\a.mp4", 5 * MB),
                        f("A\\p\\renamed.mp4", 5 * MB),
                        f("A\\p\\same.arw", 3 * MB),
                        f("A\\p\\small1.arw", 500 * KB),
                        f("A\\p\\mid.jpg", 200 * KB),
                        f("A\\p\\other.jpg", 200 * KB),
                        f("A\\p\\tiny.txt", 1000),
                    ],
                ),
                proj(
                    "A",
                    "q",
                    vec![
                        f("A\\q\\same.arw", 3 * MB),
                        f("A\\q\\small2.arw", 500 * KB),
                        f("A\\q\\mid.jpg", 200 * KB),
                        f("A\\q\\tiny.txt", 1000),
                    ],
                ),
            ],
            vec![],
        )]);
        let c = hash_candidates(&t);
        let sets: Vec<Vec<String>> = c
            .iter()
            .map(|s| s.iter().map(|f| f.rel_path.display().to_string()).collect())
            .collect();
        assert_eq!(
            sets,
            vec![
                // Size-only: two names share 5 MB.
                vec!["A\\p\\a.mp4", "A\\p\\renamed.mp4"],
                // Tier 1 with one name only: hashed too, so a false match can be refuted.
                vec!["A\\p\\same.arw", "A\\q\\same.arw"],
                // Under 1 MiB only the same-name files join; `other.jpg` stays out.
                vec!["A\\p\\mid.jpg", "A\\q\\mid.jpg"],
            ],
            "small1/small2 differ in name under 1 MiB; tiny.txt is under 64 KiB"
        );
        // Each file is in one set at most.
        let mut all: Vec<&PathBuf> = c.iter().flatten().map(|f| &f.rel_path).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn housekeeping_finds_orphans_loose_files_empties_and_raw_only() {
        let mut t = tree(vec![bucket(
            "Client",
            vec![
                proj(
                    "Client",
                    "2026.01.01 Clips",
                    vec![
                        f("Client\\2026.01.01 Clips\\C0174M01.XML", 1),
                        f("Client\\2026.01.01 Clips\\C0175M01.XML", 1),
                        f("Client\\2026.01.01 Clips\\C0175.MP4", 5 * MB),
                    ],
                ),
                proj(
                    "Client",
                    "2026.02.02 Raws",
                    vec![f("Client\\2026.02.02 Raws\\a.ARW", 10)],
                ),
                proj(
                    "Client",
                    "2026.03.03 Done",
                    vec![
                        f("Client\\2026.03.03 Done\\a.ARW", 10),
                        f("Client\\2026.03.03 Done\\a.jpg", 10),
                        f("Client\\2026.03.03 Done\\a.ARW.xmp", 1),
                    ],
                ),
            ],
            vec![f("Client\\stray.jpg", 4)],
        )]);
        t.loose_files.push(f("readme.txt", 2));
        t.empty_dirs.push(PathBuf::from("Client\\Empty"));
        let h = housekeeping(&t);
        assert_eq!(h.empty_dirs, vec![PathBuf::from("Client\\Empty")]);
        assert_eq!(h.orphan_sidecars.len(), 1);
        assert!(h.orphan_sidecars[0].rel_path.ends_with("C0174M01.XML"));
        assert_eq!(h.loose_files.len(), 2);
        assert_eq!(
            h.raw_without_edits,
            vec![(
                "Client/2026.02.02 Raws".to_string(),
                PathBuf::from("Client\\2026.02.02 Raws")
            )]
        );
    }
}
