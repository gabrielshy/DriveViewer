use std::path::{Path, PathBuf};

use dv_app::state::toggle_star;
use dv_app::{ScanStatus, State, View, fixture, open_project, view};
use rune::{Env, Key, KeyEvent, Runtime};

const SERIAL: u32 = 0xF00D_CAFE;
const DANCE: &str = "F:\\Client Work\\2026.10.24 Dance Night";
const CARD: &str = "card-F00DCAFE-Client Work-2026.10.24 Dance Night";

fn first_file() -> PathBuf {
    PathBuf::from("Client Work\\2026.10.24 Dance Night\\RAW\\DSC01.ARW")
}

fn build(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.on_key = Some(dv_app::on_key);
    rt.frame(0.0);
    rt
}

fn runtime() -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    build(s)
}

fn opened() -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    assert!(open_project(&mut s, SERIAL, Path::new(DANCE)));
    build(s)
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

#[test]
fn clicking_a_card_opens_the_project() {
    let mut rt = runtime();
    click(&mut rt, CARD);
    assert!(rt.find("project-title").is_some());
    assert!(text_present(&rt, "Dance Night"));
    let groups = keys_with(&rt, "group-");
    assert!(!groups.is_empty(), "a group section");
    assert_eq!(keys_with(&rt, "ptile-").len(), 6, "six tiles");
    assert!(rt.find("rail-info").is_some());
    // Five 1-byte fixture files and DSC06.ARW at 52,428,800 bytes (the dump's duplicate).
    assert!(text_present(&rt, "6 files · 52 MB"));
}

#[test]
fn back_returns_to_library() {
    let mut rt = opened();
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_none());
    click(&mut rt, "project-back");
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
}

#[test]
fn star_button_toggles_and_persists_in_state() {
    let mut rt = opened();
    let rel = first_file();
    let key = format!("star-F00DCAFE-{}", rel.display());
    // The button rests at opacity 0 until its tile is hovered; hover the tile first.
    let tile = format!("ptile-F00DCAFE-{}", rel.display());
    let (tx, ty) = rt.find(&tile).unwrap();
    rt.pointer_move(tx, ty);
    rt.frame(0.016);
    click(&mut rt, &key);
    assert!(rt.state.is_starred(SERIAL, &rel));
    assert!(rt.find("starred-strip").is_some(), "the strip appears");
    click(&mut rt, &key);
    assert!(!rt.state.is_starred(SERIAL, &rel));
    assert!(rt.find("starred-strip").is_none());
}

#[test]
fn nav_starred_shows_starred_view() {
    let mut s = State::default();
    fixture(&mut s);
    let rel = first_file();
    assert!(toggle_star(&mut s, SERIAL, &rel));
    let mut rt = build(s);
    assert_eq!(rt.state.starred_files.len(), 1);
    let count = rt
        .elements()
        .into_iter()
        .any(|e| e.path.contains("/nav-starred/") && e.text.as_deref() == Some("1"));
    assert!(count, "the rail counts the star inside nav-starred");
    click(&mut rt, "nav-starred");
    assert!(rt.find("starred-view").is_some());
    assert!(
        rt.find(&format!("ptile-F00DCAFE-{}", rel.display()))
            .is_some()
    );
    assert!(text_present(&rt, "Client Work / Dance Night"));
    click(&mut rt, "nav-library");
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
}

#[test]
fn starred_view_says_when_empty() {
    let mut rt = runtime();
    click(&mut rt, "nav-starred");
    assert!(text_present(
        &rt,
        "Nothing starred yet. Hover a photo in a project and press its star."
    ));
}

#[test]
fn escape_closes_project() {
    let mut rt = opened();
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
}

#[test]
fn escape_from_starred_returns_to_library() {
    let mut rt = runtime();
    click(&mut rt, "nav-starred");
    assert_eq!(rt.state.view, View::Starred);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
}

#[test]
fn nav_storage_opens_storage_and_escape_returns_to_library() {
    let mut rt = runtime();
    click(&mut rt, "nav-storage");
    assert_eq!(rt.state.view, View::Storage { serial: SERIAL });
    assert!(rt.state.storage.contains_key(&SERIAL));
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
}

#[test]
fn show_more_adds_tiles() {
    let mut s = State::default();
    fixture(&mut s);
    let project = &mut s.drives[0].tree.as_mut().unwrap().buckets[0].projects[1];
    project.files = (0..100u64)
        .map(|i| dv_scan::FileEntry {
            rel_path: PathBuf::from(format!("Client Work\\2026.10.24 Dance Night\\{i:03}.jpg")),
            size: 1,
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(i),
            kind: dv_scan::FileKind::Photo,
        })
        .collect();
    assert!(open_project(&mut s, SERIAL, Path::new(DANCE)));
    let mut rt = build(s);
    let before = keys_with(&rt, "ptile-").len();
    assert_eq!(before, 60);
    // The button sits below 60 tiles: scroll the page to its end first.
    rt.wheel(700.0, 500.0, -100_000.0);
    rt.frame(0.016);
    rt.frame(0.5);
    click(&mut rt, "show-more-0");
    let after = keys_with(&rt, "ptile-").len();
    assert!(after > before, "{before} -> {after}");
    assert_eq!(after, 100);
}

#[test]
fn group_sections_are_keyed_by_index_and_name() {
    let rt = opened();
    assert_eq!(keys_with(&rt, "group-"), vec!["group-0-RAW".to_string()]);
}

#[test]
fn disconnected_project_disables_open_folder() {
    let mut s = State::default();
    fixture(&mut s);
    s.drives[0].status = ScanStatus::Disconnected;
    assert!(open_project(&mut s, SERIAL, Path::new(DANCE)));
    let rt = build(s);
    // `ElementInfo` carries no disabled flag; the dimmed button and the word stand in for it.
    assert!(text_present(&rt, "Disconnected"));
    let (_, opacity) = rt.presented("project-open").unwrap();
    assert!(opacity < 0.6, "Open folder is dimmed, got {opacity}");
    let (_, copy) = rt.presented("project-copy").unwrap();
    assert!(copy > 0.9, "Copy path stays enabled");
}

#[test]
fn a_group_of_only_sidecars_gets_no_grid_section_but_keeps_its_bytes() {
    let mut s = State::default();
    fixture(&mut s);
    let project = &mut s.drives[0].tree.as_mut().unwrap().buckets[0].projects[1];
    let before: u64 = project.files.iter().map(|f| f.size).sum();
    project.files.push(dv_scan::FileEntry {
        rel_path: PathBuf::from("Client Work\\2026.10.24 Dance Night\\Notes\\a.xmp"),
        size: 1000,
        modified: std::time::UNIX_EPOCH,
        kind: dv_scan::FileKind::Other,
    });
    assert!(open_project(&mut s, SERIAL, Path::new(DANCE)));
    let groups = &s.project.as_ref().unwrap().groups;
    assert_eq!(groups.len(), 2);
    let bytes: u64 = groups.iter().map(|g| g.bytes).sum();
    assert_eq!(bytes, before + 1000);
    let rt = build(s);
    assert_eq!(keys_with(&rt, "group-"), vec!["group-0-RAW".to_string()]);
}
