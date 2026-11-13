//! The Settings screen: Start with Windows, keep running in the tray, the thumbnail cache (its
//! size, cap and a two-press clear), the log folder and the version. Every value it shows comes
//! from the state; the cache size is measured on the cache thread.

use std::time::Instant;

use rune::{El, col, el, row, text};

use crate::format;
use crate::shell;
use crate::state::{
    CAP_CHOICES, SettingChange, State, cap_bytes, connected_cache_bytes, press_clear, set_setting,
};
use crate::theme::{self, RADIUS_CARD, RADIUS_CONTROL, palette};

/// Width of the column of setting cards.
pub const SETTINGS_WIDTH: f32 = 680.0;
/// The switch's track.
const TRACK_W: f32 = 36.0;
const TRACK_H: f32 = 20.0;
const KNOB: f32 = 14.0;

/// A card in the Storage screen's style.
fn card(key: &'static str) -> El {
    let p = palette();
    col()
        .key(key)
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(RADIUS_CARD)
        .fill(p.card)
        .border(1.0, p.border)
}

fn title(t: &'static str) -> El {
    let p = palette();
    text(t).font(theme::UI_STRONG).color(p.text)
}

fn helper(t: &'static str) -> El {
    let p = palette();
    text(t).font(theme::UI).color(p.text2).wrap().w_full()
}

/// A 36 by 20 switch: amber track with the knob at the right when on, a dark track with a
/// muted knob at the left when off.
pub fn switch(key: &'static str, label: &'static str, on: bool) -> El {
    let p = palette();
    let knob = el()
        .w(KNOB)
        .h(KNOB)
        .radius(KNOB / 2.0)
        .fill(if on { p.text } else { p.muted });
    let track = row()
        .key(key)
        .role("switch")
        .label(label)
        .checked(on)
        .w(TRACK_W)
        .h(TRACK_H)
        .px(3.0)
        .center_y()
        .radius(TRACK_H / 2.0);
    let track = if on {
        track.fill(p.accent).border(1.0, p.accent).justify_end()
    } else {
        track.fill(p.raised).border(1.0, p.border).hover(p.card)
    };
    track.child(knob)
}

/// A card with a title, an optional helper line, and a switch on the right.
fn switch_card(
    key: &'static str,
    name: &'static str,
    help: Option<&'static str>,
    switch: El,
) -> El {
    let mut words = col().grow(1.0).min_w(0.0).gap(6.0).child(title(name));
    if let Some(h) = help {
        words = words.child(helper(h));
    }
    card(key).child(
        row()
            .w_full()
            .gap(16.0)
            .center_y()
            .child(words)
            .child(switch),
    )
}

/// A small text button: amber when `on` (the chosen cap).
fn chip(key: String, label: String, on: bool) -> El {
    let p = palette();
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(10.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(if on { p.accent_bg } else { p.raised })
        .border(1.0, if on { p.accent_border } else { p.border })
        .hover(p.card)
        .child(
            text(label)
                .font(theme::MONO)
                .color(if on { p.accent } else { p.text2 }),
        )
}

/// A secondary button.
fn button(key: &'static str, label: &'static str) -> El {
    let p = palette();
    row()
        .key(key)
        .role("button")
        .label(label)
        .h(30.0)
        .px(12.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(p.raised)
        .border(1.0, p.border)
        .hover(p.card)
        .child(text(label).font(theme::UI).color(p.text))
}

fn cache_card(s: &State) -> El {
    let p = palette();
    let cap = s.settings.cache_cap_gb;
    let usage = match s.cache_bytes {
        Some(b) => format!(
            "{} of {} cap",
            format::bytes(b),
            format::bytes(cap_bytes(cap))
        ),
        None => format!("Measuring. Cap {}.", format::bytes(cap_bytes(cap))),
    };
    let location = s
        .cache_location
        .as_ref()
        .map_or_else(String::new, |d| d.display().to_string());

    let mut caps = row().gap(6.0).center_y();
    for gb in CAP_CHOICES {
        caps = caps.child(
            chip(format!("cap-{gb}"), format!("{gb} GB"), gb == cap).on_press(
                move |s: &mut State| {
                    set_setting(s, SettingChange::CacheCapGb(gb));
                },
            ),
        );
    }

    let armed = s.clear_armed();
    let clear = row()
        .key("cache-clear")
        .role("button")
        .label(if armed {
            "Press again to clear"
        } else {
            "Clear cache"
        })
        .h(30.0)
        .px(12.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(if armed { p.accent_bg } else { p.raised })
        .border(1.0, if armed { p.accent_border } else { p.border })
        .hover(p.card)
        .on_press(|s: &mut State| {
            press_clear(s, Instant::now());
        })
        .child(
            text(if armed {
                "Press again to clear"
            } else {
                "Clear cache"
            })
            .font(theme::UI)
            .color(if armed { p.accent } else { p.text }),
        );

    // Eviction never touches a connected drive's previews, so the cap cannot be met while
    // they alone exceed it.
    let connected = connected_cache_bytes(s);
    let over = (connected > cap_bytes(cap)).then(|| {
        text(format!(
            "Connected drives use {}. The cap applies to drives that are unplugged.",
            format::bytes(connected)
        ))
        .key("cache-connected")
        .font(theme::UI)
        .color(p.text2)
        .wrap()
        .w_full()
    });

    let mut body = card("set-cache")
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .gap(16.0)
                .child(title("Thumbnail cache"))
                .child(
                    text(usage)
                        .key("cache-usage")
                        .font(theme::MONO)
                        .color(p.text2),
                ),
        )
        .child(
            text(location)
                .key("cache-location")
                .font(theme::MONO)
                .color(p.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(text("Cap").font(theme::UI).color(p.text2))
                .child(caps)
                .child(el().grow(1.0))
                .child(clear),
        );
    if let Some(over) = over {
        body = body.child(over);
    }
    body.child(helper(
        "Stars and settings are kept. Nothing on your drives is touched.",
    ))
}

fn about_card(s: &State) -> El {
    let p = palette();
    let mut open = button("open-log", "Open log folder");
    if let Some(dir) = s.cache_location.clone() {
        open = open.on_press(move |_s: &mut State| shell::open_folder(dir.clone()));
    }
    card("set-about").child(
        row()
            .w_full()
            .gap(16.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .child(title("Log and version"))
                    .child(
                        text(format!("DriveViewer {}", env!("CARGO_PKG_VERSION")))
                            .key("app-version")
                            .font(theme::MONO)
                            .color(p.text2),
                    ),
            )
            .child(open),
    )
}

pub fn settings(s: &State) -> El {
    let p = palette();
    let autostart = s.settings.autostart;
    let tray = s.settings.keep_in_tray;
    let cards = col()
        .w_full()
        .max_w(SETTINGS_WIDTH)
        .gap(16.0)
        .child(switch_card(
            "set-autostart-card",
            "Start with Windows",
            Some("Opens in the background and shows itself when a drive is plugged in."),
            switch("set-autostart", "Start with Windows", autostart).on_press(
                move |s: &mut State| {
                    set_setting(s, SettingChange::Autostart(!s.settings.autostart));
                },
            ),
        ))
        .child(switch_card(
            "set-tray-card",
            "Keep running in the tray when the window is closed",
            Some("Off: closing the window quits DriveViewer."),
            switch(
                "set-tray",
                "Keep running in the tray when the window is closed",
                tray,
            )
            .on_press(move |s: &mut State| {
                set_setting(s, SettingChange::KeepInTray(!s.settings.keep_in_tray));
            }),
        ))
        .child(cache_card(s))
        .child(about_card(s));
    col()
        .key("settings-view")
        .w_full()
        .padding(32.0)
        .gap(28.0)
        .child(text("Settings").font(theme::H1).color(p.text))
        .child(cards)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache_ops::CacheCmd;
    use crate::project::View;
    use crate::state::{CLEAR_CONFIRM, CLEAR_MIN_GAP, fixture, open_settings};
    use rune::{Env, Key, KeyEvent, Runtime};

    fn runtime() -> Runtime<State> {
        let mut s = State::default();
        fixture(&mut s);
        let mut rt = Runtime::new(s, crate::view, (1440.0, 900.0), Env::new(true, 1.0));
        rt.on_key = Some(crate::on_key);
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }

    fn has_text(rt: &Runtime<State>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(needle))
    }

    fn clears(s: &State) -> usize {
        s.cache_cmds
            .iter()
            .filter(|c| **c == CacheCmd::Clear)
            .count()
    }

    #[test]
    fn nav_settings_shows_the_screen_and_asks_for_the_cache_size() {
        let mut rt = runtime();
        assert!(rt.find("nav-settings").is_some());
        click(&mut rt, "nav-settings");
        assert_eq!(rt.state.view, View::Settings);
        assert!(rt.find("settings-view").is_some());
        for key in [
            "set-autostart",
            "set-tray",
            "cap-1",
            "cap-2",
            "cap-4",
            "cap-8",
            "cap-16",
            "cache-clear",
            "open-log",
            "app-version",
        ] {
            assert!(rt.find(key).is_some(), "{key}");
        }
        assert_eq!(rt.state.cache_cmds.last(), Some(&CacheCmd::Usage));
        assert!(has_text(
            &rt,
            "Opens in the background and shows itself when a drive is plugged in."
        ));
        assert!(has_text(
            &rt,
            "Stars and settings are kept. Nothing on your drives is touched."
        ));
        assert!(has_text(
            &rt,
            &format!("DriveViewer {}", env!("CARGO_PKG_VERSION"))
        ));
    }

    #[test]
    fn switches_flip_the_settings_and_save_them() {
        let mut rt = runtime();
        click(&mut rt, "nav-settings");
        let before = rt.state.settings.clone();
        click(&mut rt, "set-autostart");
        assert_eq!(rt.state.settings.autostart, !before.autostart);
        assert_eq!(
            rt.state.cache_cmds.last(),
            Some(&CacheCmd::SaveSettings(rt.state.settings.clone()))
        );
        click(&mut rt, "set-tray");
        assert_eq!(rt.state.settings.keep_in_tray, !before.keep_in_tray);
        assert_eq!(
            rt.state.cache_cmds.last(),
            Some(&CacheCmd::SaveSettings(rt.state.settings.clone()))
        );
        click(&mut rt, "set-autostart");
        assert_eq!(rt.state.settings.autostart, before.autostart);
    }

    #[test]
    fn cap_buttons_set_the_cap_and_a_lower_cap_evicts() {
        let mut rt = runtime();
        click(&mut rt, "nav-settings");
        assert_eq!(rt.state.settings.cache_cap_gb, 4);
        click(&mut rt, "cap-16");
        assert_eq!(rt.state.settings.cache_cap_gb, 16);
        assert!(
            !rt.state
                .cache_cmds
                .iter()
                .any(|c| matches!(c, CacheCmd::Evict { .. })),
            "a higher cap evicts nothing"
        );
        click(&mut rt, "cap-2");
        assert_eq!(rt.state.settings.cache_cap_gb, 2);
        let n = rt.state.cache_cmds.len();
        assert_eq!(
            rt.state.cache_cmds[n - 2],
            CacheCmd::SaveSettings(rt.state.settings.clone())
        );
        assert!(matches!(
            &rt.state.cache_cmds[n - 1],
            CacheCmd::Evict {
                cap_bytes: 2_000_000_000,
                ..
            }
        ));
    }

    #[test]
    fn clear_needs_a_second_press_within_four_seconds() {
        let mut rt = runtime();
        click(&mut rt, "nav-settings");
        assert!(has_text(&rt, "Clear cache"));
        click(&mut rt, "cache-clear");
        assert_eq!(clears(&rt.state), 0, "one press clears nothing");
        assert!(rt.state.clear_armed());
        assert!(has_text(&rt, "Press again to clear"));
        // A double-click's second press is not a confirmation.
        click(&mut rt, "cache-clear");
        assert_eq!(clears(&rt.state), 0, "too soon after the first");
        assert!(rt.state.clear_armed());
        std::thread::sleep(CLEAR_MIN_GAP + std::time::Duration::from_millis(50));
        click(&mut rt, "cache-clear");
        assert_eq!(clears(&rt.state), 1, "the second press clears");
        assert!(!rt.state.clear_armed());
        assert!(has_text(&rt, "Clear cache"));
    }

    #[test]
    fn a_second_press_after_four_seconds_only_arms_again() {
        let mut s = State::default();
        let t0 = Instant::now();
        press_clear(&mut s, t0);
        press_clear(
            &mut s,
            t0 + CLEAR_CONFIRM + std::time::Duration::from_millis(1),
        );
        assert_eq!(clears(&s), 0);
        assert!(s.clear_armed(), "armed again by the late press");
        press_clear(
            &mut s,
            t0 + CLEAR_CONFIRM + std::time::Duration::from_millis(500),
        );
        assert_eq!(clears(&s), 1);
    }

    const NOTE: &str = "Connected drives use 5.0 GB. The cap applies to drives that are unplugged.";

    #[test]
    fn the_cache_card_says_when_connected_drives_alone_exceed_the_cap() {
        let mut rt = runtime();
        let fx = rt.state.drives[0].drive.serial;
        rt.state.cache_bytes = Some(5_500_000_000);
        rt.state.cache_by_drive = vec![(fx, 5_000_000_000), (0xBEEF, 500_000_000)];
        click(&mut rt, "nav-settings");
        assert!(rt.find("cache-connected").is_some());
        assert!(
            has_text(&rt, NOTE),
            "{:?}",
            rt.elements()
                .iter()
                .filter_map(|e| e.text.clone())
                .collect::<Vec<_>>()
        );
        click(&mut rt, "cap-8");
        assert!(
            rt.find("cache-connected").is_none(),
            "under the cap: no note"
        );
    }

    #[test]
    fn escape_returns_to_the_library() {
        let mut rt = runtime();
        click(&mut rt, "nav-settings");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        rt.frame(0.016);
        assert_eq!(rt.state.view, View::Library);
        assert!(rt.find("settings-view").is_none());
    }

    #[test]
    fn open_settings_disarms_the_clear_button() {
        let mut s = State::default();
        press_clear(&mut s, Instant::now());
        open_settings(&mut s);
        assert!(!s.clear_armed());
    }
}
