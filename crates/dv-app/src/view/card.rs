use dv_scan::{FileKind, Project};
use rune::{El, SurfaceFit, col, el, row, text};

use crate::format;
use crate::state::{State, ThumbState, open_project};
use crate::theme::{self, RADIUS_CARD, palette};

use super::project::video_badge;

/// "2026.10.24 Dance Night" shows as "Dance Night"; a name without a date is unchanged.
pub fn display_name(p: &Project) -> String {
    if p.date.is_none() {
        return p.name.clone();
    }
    let rest: String = p
        .name
        .chars()
        .skip_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        p.name.clone()
    } else {
        trimmed.to_string()
    }
}

/// `display_name` for a bare project folder name: a leading date (digits with at least two `.`
/// or `-` separators) followed by a space is dropped; anything else is unchanged.
pub fn display_name_str(name: &str) -> String {
    let prefix: String = name
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    let seps = prefix.chars().filter(|c| *c == '.' || *c == '-').count();
    if seps < 2 {
        return name.to_string();
    }
    let rest = name[prefix.len()..].trim();
    if rest.is_empty() {
        name.to_string()
    } else {
        rest.to_string()
    }
}

pub fn card(s: &State, serial: u32, bucket_name: &str, p: &Project) -> El {
    let pal = palette();
    let st = &p.stats;
    let picks = s.picks.get(&(serial, p.path.clone()));

    // Six tile slots: a ready pick draws its thumbnail, a pending one keeps the
    // alternating tones, and a failed or missing one falls back to the darker tone.
    let tile = |i: usize| {
        let key = format!("tile-{serial:08X}-{}-{i}", p.name);
        let base = el().key(key.clone()).grow(1.0).min_w(0.0).h(52.0);
        let Some(rel) = picks.and_then(|v| v.get(i)) else {
            return base.fill(pal.tile_a);
        };
        let base = if dv_scan::kind_of(rel) == FileKind::Video {
            base.child(video_badge(format!("vbadge-{key}")))
        } else {
            base
        };
        match s.thumbs.get(&(serial, rel.clone())) {
            Some(ThumbState::Ready(img)) => base
                .fill(pal.tile_a)
                .pixels_fit(img.pixels(), SurfaceFit::Fill),
            Some(ThumbState::Pending) => base.fill(if i.is_multiple_of(2) {
                pal.tile_a
            } else {
                pal.tile_b
            }),
            _ => base.fill(pal.tile_a),
        }
    };
    let tiles = col()
        .w_full()
        .gap(2.0)
        .fill(pal.bg)
        .child(
            row()
                .w_full()
                .gap(2.0)
                .child(tile(0))
                .child(tile(1))
                .child(tile(2)),
        )
        .child(
            row()
                .w_full()
                .gap(2.0)
                .child(tile(3))
                .child(tile(4))
                .child(tile(5)),
        );

    let mut stats = row().gap(10.0);
    if st.raws > 0 {
        stats = stats.child(
            text(format!("{} ARW", format::count(st.raws)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    if st.photos > 0 {
        stats = stats.child(
            text(format!("{} JPG", format::count(st.photos)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    if st.videos > 0 {
        stats = stats.child(
            text(format!("{} MP4", format::count(st.videos)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    stats = stats.child(
        text(format::bytes(st.bytes))
            .font(theme::MONO)
            .color(pal.muted),
    );

    let date = match p.date {
        Some(d) => format::date_label(d),
        None => "No date".to_string(),
    };

    let meta = col()
        .px(14.0)
        .pt(12.0)
        .pb(14.0)
        .gap(6.0)
        .child(
            row()
                .justify_between()
                .gap(12.0)
                .child(
                    text(display_name(p))
                        .font(theme::UI_STRONG)
                        .color(pal.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(text(date).font(theme::MONO).color(pal.muted)),
        )
        .child(stats);

    let path = p.path.clone();
    col()
        .key(format!("card-{:08X}-{}-{}", serial, bucket_name, p.name))
        .on_press(move |s: &mut State| {
            open_project(s, serial, &path);
        })
        .role("button")
        .label(display_name(p))
        .grow(1.0)
        .min_w(0.0)
        .radius(RADIUS_CARD)
        .fill(pal.card)
        .border(1.0, pal.border)
        .hover(pal.raised)
        .clip_rounded(RADIUS_CARD)
        .child(tiles)
        .child(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_scan::{Date, Stats};
    use std::path::PathBuf;

    fn p(name: &str, date: Option<Date>) -> Project {
        Project {
            name: name.into(),
            path: PathBuf::new(),
            date,
            stats: Stats::default(),
            files: Vec::new(),
        }
    }

    #[test]
    fn display_name_str_drops_a_date_prefix() {
        assert_eq!(display_name_str("2026.10.24 Dance Night"), "Dance Night");
        assert_eq!(display_name_str("2026.8.9 Charlotte, NC"), "Charlotte, NC");
        assert_eq!(display_name_str("2026-10-24"), "2026-10-24");
        assert_eq!(display_name_str("MetroPowerlifting"), "MetroPowerlifting");
        assert_eq!(display_name_str("Dance Night"), "Dance Night");
    }

    #[test]
    fn display_name_drops_the_date_prefix() {
        let d = Some(Date {
            year: 2026,
            month: 10,
            day: 24,
        });
        assert_eq!(display_name(&p("2026.10.24 Dance Night", d)), "Dance Night");
        assert_eq!(
            display_name(&p("2026.8.9 Charlotte, NC", d)),
            "Charlotte, NC"
        );
        assert_eq!(
            display_name(&p("2026-08-14", d)),
            "2026-08-14",
            "a bare date keeps its name"
        );
        assert_eq!(
            display_name(&p("MetroPowerlifting", None)),
            "MetroPowerlifting"
        );
    }
}
