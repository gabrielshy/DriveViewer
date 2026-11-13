use std::path::PathBuf;

use dv_app::{ScanStatus, State, View, apply_hash, fixture, open_storage, start_hashing, view};
use dv_dupes::HashMsg;
use dv_scan::{DupGroup, FileEntry, FileKind};
use rune::{Env, Key, KeyEvent, Runtime};

const SERIAL: u32 = 0xF00D_CAFE;
const DANCE_CELL: &str = "tm-F00DCAFE-Client Work/2026.10.24 Dance Night";
const COMPARE: &str = "overlap-F00DCAFE-2026-10-24-compare";

fn build(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.on_key = Some(dv_app::on_key);
    rt.frame(0.0);
    rt
}

/// The fixture on the Library, then the Storage nav pressed.
fn storage() -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    let mut rt = build(s);
    click(&mut rt, "nav-storage");
    rt
}

fn text_present(rt: &Runtime<State>, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(needle))
}

fn keys_with(rt: &Runtime<State>, prefix: &str) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with(prefix))
        .collect()
}

fn click(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}

/// Scrolls the content to its end, where the Housekeeping card sits.
fn scroll_to_end(rt: &mut Runtime<State>) {
    rt.wheel(700.0, 500.0, -100_000.0);
    rt.frame(0.016);
    rt.frame(0.5);
}

#[test]
fn nav_storage_shows_the_storage_view() {
    let rt = storage();
    assert_eq!(rt.state.view, View::Storage { serial: SERIAL });
    assert!(rt.find("storage-view").is_some());
    assert!(rt.find("storage-placeholder").is_none());
    assert!(text_present(&rt, "1.27 TB of 3.70 TB"));
    assert!(text_present(&rt, "3 folders, 10 projects, 8,019 files"));
}

#[test]
fn treemap_has_a_cell_per_project_or_merged_cell() {
    let rt = storage();
    let mut cells = keys_with(&rt, "tm-");
    cells.sort();
    let want = [
        "tm-F00DCAFE-Client Work/2 smaller",
        "tm-F00DCAFE-Client Work/2026.10.10 Marina Wedding",
        "tm-F00DCAFE-Client Work/2026.10.24 Dance Night",
        "tm-F00DCAFE-Client Work/2026.10.29 Club Mixer",
        "tm-F00DCAFE-Client Work/MetroPowerlifting",
        "tm-F00DCAFE-Dump/2026",
        "tm-F00DCAFE-Dump/Loose files",
        "tm-F00DCAFE-Gym/2026.10.21 220kg Deadlift",
        "tm-F00DCAFE-Gym/2026.10.31 H-TOWN SHOWDOWN",
        "tm-F00DCAFE-Gym/Gym Edit Footage",
    ];
    assert_eq!(cells, want);
    // The big cells carry their name and bytes.
    assert!(text_present(&rt, "190 GB"));
}

#[test]
fn compare_shows_the_fixture_numbers() {
    let mut rt = storage();
    assert!(rt.find("overlap-F00DCAFE-2026-10-24").is_some());
    assert!(rt.find("compare-F00DCAFE-2026-10-24").is_none());
    click(&mut rt, COMPARE);
    assert!(rt.find("compare-F00DCAFE-2026-10-24").is_some());
    // Dance Night's DSC06.ARW matches; DSC07 and DSC08 are only in the dump; DSC01 to DSC05
    // only in the project.
    assert!(text_present(
        &rt,
        "1 file has the same name and size in the project (52 MB), 2 only in the dump, 5 only in the project"
    ));
    assert!(text_present(
        &rt,
        "Card dumps from a day that also has a project folder. Compare shows which files have a same-name, same-size copy there."
    ));
    assert!(rt.find("compare-F00DCAFE-2026-10-24-open-dump").is_some());
}

#[test]
fn pressing_the_matched_dump_cell_runs_compare() {
    let mut s = State::default();
    fixture(&mut s);
    // At the fixture's 151 MB the dump column has no width to press; count its project as
    // 200 GB so the cell is a real target (Compare reads the files, not this total).
    let tree = s.drives[0].tree.as_mut().unwrap();
    let dump = tree.buckets.iter_mut().find(|b| b.name == "Dump").unwrap();
    dump.projects[0].stats.bytes = 200_000_000_000;
    assert!(open_storage(&mut s, SERIAL));
    let mut rt = build(s);
    assert!(rt.find("compare-F00DCAFE-2026-10-24").is_none());
    click(&mut rt, "tm-F00DCAFE-Dump/2026");
    assert!(matches!(rt.state.view, View::Storage { .. }));
    assert!(rt.find("compare-F00DCAFE-2026-10-24").is_some());
}

const DANCE_DSC06: &str = "Client Work\\2026.10.24 Dance Night\\RAW\\DSC06.ARW";
const DUMP_DSC06: &str = "Dump\\2026\\2026-10-24\\DSC06.ARW";
const RENAMED: &str = "Gym\\Gym Edit Footage\\renamed.ARW";
const DUP_SIZE: u64 = 52_428_800;

fn every_text(rt: &Runtime<State>) -> String {
    rt.elements()
        .iter()
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_unique_keys(rt: &Runtime<State>) {
    let mut keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    let n = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), n, "duplicate element keys");
}

#[test]
fn reclaim_lists_the_unchecked_pair_without_counting_it() {
    let rt = storage();
    // Hashing never ran on the fixture: the same-name pair is listed but not recoverable.
    assert!(text_present(&rt, "No checked duplicates yet."));
    assert!(text_present(
        &rt,
        "1 group with the same name and size, not yet checked"
    ));
    assert!(!every_text(&rt).contains("recoverable"));
    assert!(!every_text(&rt).contains("verified by content"));
    assert!(rt.find(&format!("dup-{DANCE_DSC06}")).is_some());
    assert!(text_present(&rt, "DSC06.ARW"));
    assert!(text_present(&rt, "same name and size, not checked"));
    assert!(text_present(&rt, "Client Work / Dance Night / RAW"));
    assert!(text_present(&rt, "Dump / 2026 / 2026-10-24"));
    assert_eq!(keys_with(&rt, "open-").len(), 2, "one Open per copy");
}

/// The fixture plus `renamed.ARW`, a differently named file of the duplicate's size, hashed
/// with the given hashes for (Dance DSC06, Dump DSC06, renamed), then the Storage screen.
fn hashed(h_dance: u8, h_dump: u8, h_renamed: u8) -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    let tree = s.drives[0].tree.as_mut().unwrap();
    let gym = tree.buckets.iter_mut().find(|b| b.name == "Gym").unwrap();
    let p = gym
        .projects
        .iter_mut()
        .find(|p| p.name == "Gym Edit Footage")
        .unwrap();
    p.files.push(FileEntry {
        rel_path: PathBuf::from(RENAMED),
        size: DUP_SIZE,
        modified: std::time::UNIX_EPOCH,
        kind: FileKind::Raw,
    });
    assert!(open_storage(&mut s, SERIAL));
    start_hashing(&mut s, SERIAL);
    assert_eq!(s.storage[&SERIAL].candidates_pending, 3);
    for (rel, h) in [
        (DANCE_DSC06, h_dance),
        (DUMP_DSC06, h_dump),
        (RENAMED, h_renamed),
    ] {
        apply_hash(
            &mut s,
            HashMsg {
                serial: SERIAL,
                scan_gen: 0,
                rel_path: PathBuf::from(rel),
                result: Ok([h; 32]),
            },
        );
    }
    build(s)
}

#[test]
fn a_file_in_a_same_name_pair_and_a_hash_match_is_listed_once() {
    // Dance's DSC06 matches the renamed file, not the dump's DSC06: one checked pair, and the
    // same-name pair is refuted and gone.
    let rt = hashed(1, 2, 1);
    let m = &rt.state.storage[&SERIAL];
    assert_eq!(m.checked.len(), 1);
    assert!(m.unchecked.is_empty());
    assert!(text_present(&rt, "Duplicates: 1 group, 52 MB recoverable"));
    assert!(text_present(&rt, "start, end and size match"));
    assert!(!text_present(&rt, "same name and size, not checked"));
    let mut open = keys_with(&rt, "open-");
    open.sort();
    assert_eq!(
        open,
        vec![format!("open-{DANCE_DSC06}"), format!("open-{RENAMED}")]
    );
    // Names differ, so each copy names its file.
    assert!(text_present(&rt, "Gym / Gym Edit Footage / renamed.ARW"));
    assert_unique_keys(&rt);
}

#[test]
fn three_equal_hashes_make_one_checked_group_of_three() {
    let rt = hashed(4, 4, 4);
    let m = &rt.state.storage[&SERIAL];
    assert_eq!(m.checked.len(), 1);
    assert_eq!(m.checked[0].files.len(), 3);
    assert!(m.unchecked.is_empty());
    assert!(text_present(&rt, "Duplicates: 1 group, 105 MB recoverable"));
    assert_eq!(keys_with(&rt, "open-").len(), 3);
    assert_unique_keys(&rt);
}

#[test]
fn a_refuted_same_name_pair_leaves_no_group_and_no_bytes() {
    let rt = hashed(1, 2, 3);
    let m = &rt.state.storage[&SERIAL];
    assert!(m.checked.is_empty());
    assert!(m.unchecked.is_empty());
    assert!(text_present(&rt, "No duplicates found."));
    assert!(keys_with(&rt, "open-").is_empty());
}

#[test]
fn show_all_caps_at_200_groups() {
    let mut s = State::default();
    fixture(&mut s);
    assert!(open_storage(&mut s, SERIAL));
    let m = s.storage.get_mut(&SERIAL).unwrap();
    m.unchecked.clear();
    m.checked = (0..250u64)
        .map(|i| DupGroup {
            size: 1_000_000 + i,
            files: (0..2)
                .map(|c| FileEntry {
                    rel_path: PathBuf::from(format!("Gym\\P{c}\\f{i}.ARW")),
                    size: 1_000_000 + i,
                    modified: std::time::UNIX_EPOCH,
                    kind: FileKind::Raw,
                })
                .collect(),
            verified: true,
        })
        .collect();
    let mut expanded = State::default();
    fixture(&mut expanded);
    expanded.storage = s.storage.clone();
    expanded.view = s.view.clone();
    expanded.storage_expand_dupes = true;
    let rt = build(s);
    assert_eq!(keys_with(&rt, "dup-").len(), 12);
    assert!(text_present(&rt, "Show all 250"));
    let rt = build(expanded);
    assert_eq!(keys_with(&rt, "dup-").len(), 200);
    assert!(text_present(&rt, "Show fewer"));
    assert!(text_present(&rt, "and 50 more"));
    assert_unique_keys(&rt);
}

#[test]
fn housekeeping_row_reveals_the_loose_file() {
    let mut rt = storage();
    assert!(!text_present(&rt, "Dump\\import log.txt"));
    scroll_to_end(&mut rt);
    click(&mut rt, "hk-loose");
    assert!(text_present(&rt, "Dump\\import log.txt"));
    assert!(rt.find("hk-loose-0-open").is_some());
    // Let the expansion settle before pressing again.
    rt.frame(1.0);
    click(&mut rt, "hk-loose");
    assert_eq!(rt.state.storage_hk_open, None);
    // Let the removed rows finish leaving.
    rt.frame(2.0);
    assert!(!text_present(&rt, "Dump\\import log.txt"), "collapses");
}

#[test]
fn pressing_a_project_cell_opens_it() {
    let mut rt = storage();
    click(&mut rt, DANCE_CELL);
    assert!(rt.find("project-title").is_some());
    assert!(matches!(rt.state.view, View::Project { .. }));
}

#[test]
fn escape_returns_to_library() {
    let mut rt = storage();
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("storage-view").is_none());
}

#[test]
fn disconnected_drive_dims_open_buttons() {
    let mut s = State::default();
    fixture(&mut s);
    s.drives[0].status = ScanStatus::Disconnected;
    assert!(open_storage(&mut s, SERIAL));
    let rt = build(s);
    assert!(text_present(&rt, "Disconnected"));
    let open = keys_with(&rt, "open-");
    assert!(!open.is_empty());
    let (_, opacity) = rt.presented(&open[0]).unwrap();
    assert!(opacity < 0.6, "Open is dimmed, got {opacity}");
}

#[test]
fn no_tree_yet_says_scanning() {
    let mut s = State::default();
    fixture(&mut s);
    s.drives[0].tree = None;
    s.drives[0].status = ScanStatus::Scanning;
    assert!(open_storage(&mut s, SERIAL));
    let rt = build(s);
    assert!(rt.find("storage-view").is_some());
    assert!(text_present(
        &rt,
        "Scanning. Storage appears when the scan finishes."
    ));
}
