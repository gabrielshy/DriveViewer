//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod cache_ops;
pub mod collage;
pub mod colors;
pub mod format;
pub mod info;
pub mod logging;
pub mod previews;
pub mod project;
pub mod settings;
pub mod shell;
pub mod state;
pub mod storage;
pub mod theme;
pub mod tray;
pub mod view;

pub use collage::Collage;
pub use info::{InfoMsg, ProjectInfo};
pub use project::{Group, ProjectModel, View};
pub use state::{
    DriveView, ScanStatus, State, ThumbState, apply_hash, fixture, fixture_colors, go_library,
    open_colors, open_project, open_starred, open_storage, plan_previews, poll, run_color_query,
    run_compare, setup, show_more_in, start_hashing,
};
pub use storage::{HkKind, StorageModel, TreemapCell, TreemapColumn, treemap};
pub use view::view;

use rune::{AppSpec, Key, KeyEvent, Tx};

pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        min_size: Some((960.0, 600.0)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[
            ("fixture", fixture),
            ("fixture-project", fixture_project),
            ("fixture-storage", fixture_storage),
            ("fixture-colors", fixture_colors_scene),
            ("fixture-settings", fixture_settings),
        ],
        ..AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
    }
}

/// What closing the window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// The window hides; the app, its tray icon and the drive watcher keep running.
    Hide,
    /// The app quits.
    Quit,
}

/// Keep in tray (the default) hides the window on close; otherwise closing quits.
pub fn close_action(settings: &settings::Settings) -> CloseAction {
    if settings.keep_in_tray {
        CloseAction::Hide
    } else {
        CloseAction::Quit
    }
}

/// `App::on_close`: the app runs with `keep_running`, so a close hides the window unless the
/// user turned Keep in tray off.
pub fn on_close(s: &mut State, tx: &mut Tx) {
    match close_action(&s.settings) {
        CloseAction::Hide => logging::log("dv: window closed; still running in the tray"),
        CloseAction::Quit => tx.quit(),
    }
}

/// `App::on_quit`: takes the tray icon down and stops the workers within a bounded time.
pub fn on_quit(s: &mut State, _tx: &mut Tx) {
    // Here rather than after `run` returns: with a window, the process can end soon after the
    // loop does (seen in debug builds), and an icon never deleted lingers in the tray.
    tray::remove();
    state::shutdown(s);
    logging::log("dv: shutdown finished");
    // The last lines reach the file even when the process ends right after `run` returns.
    logging::flush(std::time::Duration::from_millis(200));
}

/// `App::on_reopen` (a second launch on Windows): Rune's default brings the window back; this
/// only records that a window has been shown.
pub fn on_reopen(_s: &mut State, _has_visible: bool, _tx: &mut Tx) -> bool {
    state::note_shown();
    false
}

/// The link a launch passes to quit the running app (`driveviewer.exe driveviewer://quit`):
/// Rune's single instance hands it to the running process, so scripts can quit it cleanly.
pub const QUIT_LINK: &str = "driveviewer://quit";

/// Whether `url` is the quit link (case and a trailing slash ignored).
pub fn is_quit_link(url: &str) -> bool {
    url.trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(QUIT_LINK)
}

/// `App::on_open_url`: the quit link quits; any other link is logged and ignored.
pub fn on_open_url(_s: &mut State, url: &str, tx: &mut Tx) {
    if is_quit_link(url) {
        logging::log("dv: quit link received");
        tx.quit();
    } else {
        logging::log(format!("dv: ignored link {:?}", log_excerpt(url)));
    }
}

/// At most the first 200 characters of an outside string, for the log.
fn log_excerpt(s: &str) -> String {
    match s.char_indices().nth(200) {
        Some((i, _)) => format!("{}...", &s[..i]),
        None => s.to_string(),
    }
}

/// Escape leaves a project, the Starred, Colors, Storage or Settings screen for the Library.
pub fn on_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key == Key::Escape && s.view != View::Library {
        go_library(s);
        true
    } else {
        false
    }
}

/// The fixture with Dance Night open and one file starred, so the starred strip shows.
/// `--scene fixture-project` draws it.
pub fn fixture_project(s: &mut State) {
    fixture(s);
    state::toggle_star(
        s,
        0xF00D_CAFE,
        std::path::Path::new("Client Work\\2026.10.24 Dance Night\\RAW\\DSC02.ARW"),
    );
    open_project(
        s,
        0xF00D_CAFE,
        std::path::Path::new("F:\\Client Work\\2026.10.24 Dance Night"),
    );
}

/// The fixture on the Storage screen. `--scene fixture-storage` draws it.
pub fn fixture_storage(s: &mut State) {
    fixture(s);
    open_storage(s, 0xF00D_CAFE);
}

/// The fixture with a synthetic color index, one photo in the collage, on the Colors screen.
/// `--scene fixture-colors` draws it.
pub fn fixture_colors_scene(s: &mut State) {
    fixture(s);
    fixture_colors(s);
    s.collage.add(
        0xF00D_CAFE,
        std::path::Path::new(
            "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-1.jpg",
        ),
        1,
    );
    // Tolerance segment 3: tight enough that the twelve synthetic photos split by hue.
    s.color_query.tolerance = 0.12;
    open_colors(s);
}

/// The fixture on the Settings screen with a measured cache and a stable cache path.
/// `--scene fixture-settings` draws it.
pub fn fixture_settings(s: &mut State) {
    fixture(s);
    s.cache_location = Some(std::path::PathBuf::from(
        "C:\\Users\\you\\AppData\\Local\\DriveViewer",
    ));
    state::open_settings(s);
    s.cache_bytes = Some(2_318_000_000);
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Settings;

    #[test]
    fn close_hides_when_keep_in_tray_else_quits() {
        assert_eq!(close_action(&Settings::default()), CloseAction::Hide);
        let off = Settings {
            keep_in_tray: false,
            ..Settings::default()
        };
        assert_eq!(close_action(&off), CloseAction::Quit);
    }

    #[test]
    fn a_long_link_is_cut_for_the_log() {
        assert_eq!(log_excerpt("short"), "short");
        let long = "x".repeat(5000);
        assert_eq!(log_excerpt(&long).len(), 203);
    }

    #[test]
    fn only_the_quit_link_quits() {
        assert!(is_quit_link("driveviewer://quit"));
        assert!(is_quit_link("DriveViewer://Quit/"));
        assert!(!is_quit_link("driveviewer://open"));
        assert!(!is_quit_link("other://quit"));
        assert!(!is_quit_link("driveviewer://quit/now"));
    }
}
