use std::path::{Path, PathBuf};

use dv_app::colors::{ColorQuery, parse_hex};
use dv_app::{
    ScanStatus, State, View, fixture, fixture_colors, open_project, run_color_query, view,
};
use rune::{Env, Key, KeyEvent, Runtime, TextEdit};

const SERIAL: u32 = 0xF00D_CAFE;
const DANCE: &str = "F:\\Client Work\\2026.10.24 Dance Night";
const MARINA_1: &str = "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-1.jpg";

fn build(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.on_key = Some(dv_app::on_key);
    rt.poll = Some(dv_app::poll);
    rt.frame(0.0);
    rt
}

/// The fixture with the synthetic color index, on the Library.
fn indexed() -> State {
    let mut s = State::default();
    fixture(&mut s);
    fixture_colors(&mut s);
    s
}

/// The fixture with the synthetic index, then the Colors nav pressed.
fn colors() -> Runtime<State> {
    let mut rt = build(indexed());
    click(&mut rt, "nav-colors");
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

#[test]
fn nav_colors_shows_the_colors_view() {
    let rt = colors();
    assert_eq!(rt.state.view, View::Colors);
    assert!(rt.find("colors-view").is_some());
    for key in [
        "color-swatch",
        "color-hex",
        "tol-1",
        "tol-10",
        "mode-main",
        "mode-any",
        "pal-0",
        "tray",
        "tray-drag",
        "tray-copy",
        "tray-clear",
    ] {
        assert!(rt.find(key).is_some(), "no {key}");
    }
    // The default orange leads in some of the synthetic photos.
    assert!(!keys_with(&rt, "cres-").is_empty());
    assert!(text_present(&rt, "Across F:, closest first"));
    assert_eq!(keys_with(&rt, "pal-").len(), 14);
}

#[test]
fn pressing_a_palette_swatch_searches_that_color() {
    let mut rt = colors();
    rt.state.color_hits.clear();
    click(&mut rt, "pal-0");
    assert_eq!(rt.state.color_query.lab, rt.state.palette[0]);
    assert!(!rt.state.color_hits.is_empty());
    assert!(!keys_with(&rt, "cres-").is_empty());
    // The hex field follows the swatch.
    assert!(parse_hex(&rt.state.color_hex.text).is_some());
}

#[test]
fn add_button_fills_the_tray_and_clear_empties_it() {
    let mut rt = colors();
    assert!(rt.find("tray-item-0").is_none());
    assert!(text_present(&rt, "0 photos · 0 B"));
    let add = keys_with(&rt, "cadd-")[0].clone();
    click(&mut rt, &add);
    assert_eq!(rt.state.collage.len(), 1);
    assert!(rt.find("tray-item-0").is_some());
    assert!(text_present(&rt, "1 photo · 1 B"));
    // Pressing it again takes the photo out.
    click(&mut rt, &add);
    assert!(rt.state.collage.is_empty());
    click(&mut rt, &add);
    click(&mut rt, "tray-clear");
    assert!(rt.state.collage.is_empty());
    assert!(rt.find("tray-item-0").is_none());
}

#[test]
fn copy_paths_copies_the_absolute_paths() {
    let mut rt = colors();
    let adds = keys_with(&rt, "cadd-");
    click(&mut rt, &adds[0]);
    click(&mut rt, &adds[1]);
    assert_eq!(rt.state.collage.len(), 2);
    click(&mut rt, "tray-copy");
    let copied = rt.state.copied_paths.clone().expect("copy paths ran");
    let lines: Vec<&str> = copied.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|l| l.starts_with("F:\\")), "{copied}");
}

#[test]
fn absolute_paths_skip_a_disconnected_drive() {
    let mut s = indexed();
    let mut other = s.drives[0].clone();
    other.drive.serial = 7;
    other.drive.letter = 'E';
    other.status = ScanStatus::Disconnected;
    s.drives.push(other);
    s.collage.add(SERIAL, Path::new(MARINA_1), 10);
    s.collage.add(7, Path::new("Gym\\a.jpg"), 20);
    s.collage.add(99, Path::new("Gym\\b.jpg"), 30);
    assert_eq!(
        s.collage.absolute_paths(&s),
        [PathBuf::from("F:\\").join(MARINA_1)]
    );
    assert_eq!(s.collage.bytes(&s), 10);
    // The drive comes back under another letter: the live letter is used.
    s.drives[1].status = ScanStatus::Done;
    let paths = s.collage.absolute_paths(&s);
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[1], PathBuf::from("E:\\Gym\\a.jpg"));
}

#[test]
fn escape_from_colors_returns_to_the_library() {
    let mut rt = colors();
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Default::default(),
    });
    rt.frame(0.016);
    assert_eq!(rt.state.view, View::Library);
    assert!(rt.find("colors-view").is_none());
    assert!(rt.find("tray").is_none());
}

#[test]
fn the_tray_shows_on_the_project_screen_only_with_photos() {
    let mut s = indexed();
    assert!(open_project(&mut s, SERIAL, Path::new(DANCE)));
    let mut rt = build(s);
    assert!(rt.find("project-view").is_some());
    assert!(rt.find("tray").is_none());
    // Project tiles carry the add button too.
    let add = keys_with(&rt, "cadd-")[0].clone();
    click(&mut rt, &add);
    assert_eq!(rt.state.collage.len(), 1);
    assert!(rt.find("tray").is_some());
    assert!(rt.find("tray-item-0").is_some());
    click(&mut rt, "tray-clear");
    assert!(rt.find("tray").is_none());
}

#[test]
fn tolerance_and_mode_controls_change_the_query() {
    let mut rt = colors();
    click(&mut rt, "tol-10");
    assert!((rt.state.color_query.tolerance - 0.40).abs() < 1e-6);
    let wide = rt.state.color_hits.len();
    click(&mut rt, "tol-2");
    assert!((rt.state.color_query.tolerance - 0.08).abs() < 1e-6);
    assert!(rt.state.color_hits.len() <= wide);
    click(&mut rt, "mode-main");
    assert!(rt.state.color_query.main_only);
    click(&mut rt, "mode-any");
    assert!(!rt.state.color_query.main_only);
}

#[test]
fn a_typed_hex_searches_through_poll() {
    let mut rt = colors();
    rt.state.color_hex = TextEdit::new("#285AA0");
    rt.frame(0.016);
    rt.frame(0.016);
    let want = dv_preview::color::srgb_to_oklab(0x28, 0x5A, 0xA0);
    assert_eq!(rt.state.color_query.lab, want);
    // The blue Julian Photoshoot frame leads.
    assert!(
        rt.state.color_hits.first().is_some_and(|r| r
            .file
            .rel_path
            .ends_with("2026.10.16 Julian Photoshoot-2.jpg")),
        "{:?}",
        rt.state.color_hits.first()
    );
    // A malformed one changes nothing.
    rt.state.color_hex = TextEdit::new("#12");
    rt.frame(0.016);
    assert_eq!(rt.state.color_query.lab, want);
}

#[test]
fn empty_states() {
    // No index yet.
    let mut s = State::default();
    fixture(&mut s);
    let mut rt = build(s);
    click(&mut rt, "nav-colors");
    assert!(text_present(&rt, "Colors appear as previews finish."));
    assert!(text_present(
        &rt,
        "The palette appears once previews settle."
    ));
    // An index, but nothing near the color.
    let mut s = indexed();
    s.color_query = ColorQuery {
        tolerance: 0.05,
        main_only: true,
        ..ColorQuery::new([0.99, 0.0, 0.0])
    };
    s.color_hex = TextEdit::new("#FDFDFD");
    let mut rt = build(s);
    click(&mut rt, "nav-colors");
    run_color_query(&mut rt.state);
    rt.frame(0.016);
    assert!(rt.state.color_hits.is_empty());
    assert!(text_present(
        &rt,
        "No photo is led by this color. Raise the tolerance or switch to any shade."
    ));
}

/// Distinct `cres-` tile keys (the result tiles' images) on screen.
fn result_tiles(rt: &Runtime<State>) -> usize {
    let mut keys = keys_with(rt, "cres-");
    keys.sort();
    keys.dedup();
    keys.len()
}

#[test]
fn the_grid_builds_a_bounded_number_of_tiles_for_240_hits() {
    let mut s = indexed();
    dv_app::open_colors(&mut s);
    let first = s.color_hits[0].clone();
    s.color_hits = (0..240)
        .map(|i| {
            let mut r = first.clone();
            let rel = PathBuf::from(format!("Client Work\\Big\\IMG_{i:04}.jpg"));
            r.file.rel_path = rel.clone();
            r.hit.rel_path = rel;
            r
        })
        .collect();
    let mut rt = build(s);
    rt.frame(0.016);
    assert_eq!(rt.state.color_hits.len(), 240);
    assert_eq!(result_tiles(&rt), 60);
    assert!(rt.find("colors-count").is_some());
    // The button sits below the fold; its handler is what a press runs.
    assert!(rt.find("colors-show-more").is_some());
    rt.update(|s, _tx| dv_app::state::show_more_colors(s));
    rt.frame(0.016);
    assert_eq!(result_tiles(&rt), 120);
    rt.update(|s, _tx| dv_app::state::show_more_colors(s));
    rt.frame(0.016);
    // At the cap there is no further "Show more", only a note; 240 hits never build 240 tiles.
    assert!(rt.find("colors-show-more").is_none());
    assert!(rt.find("colors-capped").is_some());
    assert_eq!(result_tiles(&rt), 120);
}

#[test]
fn hex_parsing() {
    assert_eq!(parse_hex("#E0A043"), Some([0xE0, 0xA0, 0x43]));
    assert_eq!(parse_hex("e0a043"), Some([0xE0, 0xA0, 0x43]));
    assert_eq!(parse_hex(" #e0A043 "), Some([0xE0, 0xA0, 0x43]));
    assert_eq!(parse_hex("#12"), None);
    assert_eq!(parse_hex("zzzzzz"), None);
    assert_eq!(parse_hex("#E0A0431"), None);
    assert_eq!(parse_hex(""), None);
}
