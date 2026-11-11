use dv_app::{ScanStatus, State, View, fixture, open_storage, view};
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
        "1 file matches by name and size (52 MB), 2 only in the dump, 5 only in the project"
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

#[test]
fn reclaim_lists_the_duplicate() {
    let rt = storage();
    assert!(text_present(&rt, "Duplicates: 1 group, 52 MB recoverable"));
    assert!(rt.find("dup-0").is_some());
    assert!(text_present(&rt, "DSC06.ARW"));
    assert!(text_present(&rt, "same name and size"));
    assert!(text_present(&rt, "Client Work / 2026.10.24 Dance Night"));
    assert!(text_present(&rt, "Dump / 2026"));
    assert_eq!(keys_with(&rt, "open-").len(), 2, "one Open per copy");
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
