//! The notification-area icon: "Open DriveViewer", "Start with Windows" and "Quit", with a
//! tooltip that counts the connected drives. Rune runs the tray on its own thread
//! (`rune::Tray`), so it answers while the window is hidden. Headless runs and tests never
//! start one: every function here is a no-op without a running tray.

use std::sync::Mutex;

use rune::{AppHandle, Tray, TrayError, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::logging;
use crate::state::{self, SettingChange, State};

/// Icon edge in pixels.
pub const ICON_SIZE: u32 = 32;

pub const OPEN: &str = "open";
pub const AUTOSTART: &str = "autostart";
pub const QUIT: &str = "quit";

/// The running tray and what it last showed (connected drives, Start with Windows), so `sync`
/// touches the native icon only when something changed.
struct Running {
    tray: Tray,
    shown: Option<(usize, bool)>,
}

static TRAY: Mutex<Option<Running>> = Mutex::new(None);

/// A 32 by 32 straight-alpha RGBA icon drawn here: a rounded dark square with an amber dot.
pub fn icon() -> TrayIcon {
    TrayIcon::rgba(ICON_SIZE, ICON_SIZE, icon_pixels())
}

/// The icon's pixels, rows top to bottom, `ICON_SIZE * ICON_SIZE * 4` bytes.
pub fn icon_pixels() -> Vec<u8> {
    let n = ICON_SIZE as usize;
    let mut px = vec![0u8; n * n * 4];
    let (radius, inset) = (7.0f32, 1.0f32);
    let (lo, hi) = (inset, n as f32 - inset);
    let dot = (n as f32 / 2.0, 8.0f32);
    for y in 0..n {
        for x in 0..n {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Distance outside the rounded square (negative inside), for a one-pixel soft edge.
            let qx = (cx - lo - radius).min(hi - radius - cx).min(0.0);
            let qy = (cy - lo - radius).min(hi - radius - cy).min(0.0);
            let outside = (qx * qx + qy * qy).sqrt() - radius;
            let inside_square = cx >= lo && cx <= hi && cy >= lo && cy <= hi;
            let square_a = if inside_square {
                (0.5 - outside).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d = ((cx - dot.0).powi(2) + (cy - dot.0).powi(2)).sqrt();
            let dot_a = (dot.1 - d + 0.5).clamp(0.0, 1.0);
            let dark = [0x1E_u8, 0x22, 0x28];
            let amber = [0xF5_u8, 0xA6, 0x23];
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * dot_a).round() as u8;
            let i = (y * n + x) * 4;
            px[i] = mix(dark[0], amber[0]);
            px[i + 1] = mix(dark[1], amber[1]);
            px[i + 2] = mix(dark[2], amber[2]);
            px[i + 3] = (square_a.max(dot_a) * 255.0).round() as u8;
        }
    }
    px
}

/// The tooltip: the app's name and how many drives are connected.
pub fn tooltip(connected: usize) -> String {
    match connected {
        0 => "DriveViewer - no drives connected".into(),
        1 => "DriveViewer - 1 drive connected".into(),
        n => format!("DriveViewer - {n} drives connected"),
    }
}

/// The menu. Rune's tray items have no checked state at this revision, so Start with Windows
/// shows its state as a check mark in the label.
pub fn menu(autostart: bool) -> Vec<TrayItem> {
    let label = if autostart {
        "\u{2713} Start with Windows"
    } else {
        "Start with Windows"
    };
    vec![
        TrayItem::action(OPEN, "Open DriveViewer"),
        TrayItem::Separator,
        TrayItem::action(AUTOSTART, label),
        TrayItem::Separator,
        TrayItem::action(QUIT, "Quit"),
    ]
}

/// What a tray event asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    ToggleAutostart,
    Quit,
    Nothing,
}

pub fn action(ev: &TrayEvent) -> TrayAction {
    match ev {
        TrayEvent::Activate { .. } => TrayAction::Open,
        TrayEvent::Menu(id) if id == OPEN => TrayAction::Open,
        TrayEvent::Menu(id) if id == AUTOSTART => TrayAction::ToggleAutostart,
        TrayEvent::Menu(id) if id == QUIT => TrayAction::Quit,
        _ => TrayAction::Nothing,
    }
}

/// Creates the tray icon. Its handler runs on the tray's thread and only hands requests to the
/// app's loop through `handle`.
pub fn start(handle: AppHandle<State>) -> Result<Tray, TrayError> {
    let spec = TraySpec::new("com.driveviewer.app", "DriveViewer", icon())
        .tooltip(tooltip(0))
        .menu(menu(false));
    Tray::new(spec, move |ev| match action(&ev) {
        TrayAction::Open => {
            state::note_shown();
            handle.open();
        }
        TrayAction::ToggleAutostart => handle.update(|s, _tx| {
            // Before the stored settings arrive, the switch would flip the default.
            if !s.settings_loaded() {
                return;
            }
            let on = !s.settings.autostart;
            state::set_setting(s, SettingChange::Autostart(on));
            sync_state(s);
        }),
        TrayAction::Quit => {
            logging::log("dv: quit from the tray");
            handle.quit();
        }
        TrayAction::Nothing => {}
    })
}

/// Keeps `tray` alive (and its icon showing) until `remove`.
pub fn keep(tray: Tray) {
    *TRAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running { tray, shown: None });
}

/// Drops the tray, which takes the icon off the notification area.
pub fn remove() {
    let running = TRAY.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(running);
}

/// Brings the tooltip and the Start with Windows label up to date with `s`.
pub fn sync_state(s: &State) {
    let connected = s
        .drives
        .iter()
        .filter(|d| d.status != state::ScanStatus::Disconnected)
        .count();
    sync(connected, s.settings.autostart);
}

/// Updates the native tray when the connected count or the autostart setting changed.
pub fn sync(connected: usize, autostart: bool) {
    let mut guard = TRAY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(running) = guard.as_mut() else {
        return;
    };
    let before = running.shown;
    if before.map(|b| b.0) != Some(connected) {
        running.tray.set_tooltip(tooltip(connected));
    }
    if before.map(|b| b.1) != Some(autostart) {
        running.tray.set_menu(menu(autostart));
    }
    running.shown = Some((connected, autostart));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_32_by_32_rgba() {
        assert_eq!(ICON_SIZE, 32);
        assert_eq!(icon_pixels().len(), 32 * 32 * 4);
        assert_eq!(icon(), TrayIcon::rgba(32, 32, icon_pixels()));
        // Rune refuses an icon whose pixels don't match its size before touching the shell.
        let short = TraySpec::new("t", "T", TrayIcon::rgba(32, 32, vec![0; 10]));
        assert!(matches!(
            Tray::new(short, |_| {}),
            Err(TrayError::Backend(_))
        ));
    }

    #[test]
    fn icon_corners_are_clear_and_centre_is_amber() {
        let px = icon_pixels();
        let at = |x: usize, y: usize| &px[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        assert_eq!(at(0, 0)[3], 0, "top-left corner is transparent");
        assert_eq!(at(31, 31)[3], 0, "bottom-right corner is transparent");
        let c = at(16, 16);
        assert_eq!(c[3], 255);
        assert!(c[0] > 200 && c[1] > 120 && c[2] < 80, "amber centre: {c:?}");
        let edge = at(16, 3);
        assert_eq!(edge[3], 255);
        assert!(edge[0] < 60, "dark square: {edge:?}");
    }

    #[test]
    fn tooltip_counts_drives() {
        assert_eq!(tooltip(0), "DriveViewer - no drives connected");
        assert_eq!(tooltip(1), "DriveViewer - 1 drive connected");
        assert_eq!(tooltip(3), "DriveViewer - 3 drives connected");
        assert!(
            tooltip(9).encode_utf16().count() < 128,
            "fits NOTIFYICONDATA.szTip"
        );
    }

    #[test]
    fn menu_has_open_autostart_quit_and_shows_the_check() {
        let ids = |m: &[TrayItem]| -> Vec<(String, String)> {
            m.iter()
                .filter_map(|i| match i {
                    TrayItem::Action { id, label, .. } => Some((id.clone(), label.clone())),
                    _ => None,
                })
                .collect()
        };
        let off = ids(&menu(false));
        assert_eq!(
            off,
            vec![
                (OPEN.into(), "Open DriveViewer".into()),
                (AUTOSTART.into(), "Start with Windows".into()),
                (QUIT.into(), "Quit".into()),
            ]
        );
        let on = ids(&menu(true));
        assert_eq!(on[1].1, "\u{2713} Start with Windows");
    }

    #[test]
    fn events_map_to_actions() {
        assert_eq!(
            action(&TrayEvent::Activate { token: None }),
            TrayAction::Open
        );
        assert_eq!(action(&TrayEvent::Menu(OPEN.into())), TrayAction::Open);
        assert_eq!(
            action(&TrayEvent::Menu(AUTOSTART.into())),
            TrayAction::ToggleAutostart
        );
        assert_eq!(action(&TrayEvent::Menu(QUIT.into())), TrayAction::Quit);
        assert_eq!(
            action(&TrayEvent::Menu("other".into())),
            TrayAction::Nothing
        );
    }

    #[test]
    fn sync_without_a_tray_does_nothing() {
        sync(2, true);
        remove();
    }
}
