use dv_scan::Project;
use rune::{El, col, el, row, text};

use crate::format;
use crate::theme::{self, RADIUS_CARD, palette};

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

pub fn card(serial: u32, bucket_name: &str, p: &Project) -> El {
    let pal = palette();
    let s = &p.stats;

    // Six neutral tiles where the contact sheet's previews will go in Milestone 2.
    let tile = |i: usize| {
        el().grow(1.0)
            .min_w(0.0)
            .h(52.0)
            .fill(if i.is_multiple_of(2) {
                pal.tile_a
            } else {
                pal.tile_b
            })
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
    if s.raws > 0 {
        stats = stats.child(
            text(format!("{} ARW", format::count(s.raws)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    if s.photos > 0 {
        stats = stats.child(
            text(format!("{} JPG", format::count(s.photos)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    if s.videos > 0 {
        stats = stats.child(
            text(format!("{} MP4", format::count(s.videos)))
                .font(theme::MONO)
                .color(pal.muted),
        );
    }
    stats = stats.child(
        text(format::bytes(s.bytes))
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

    col()
        .key(format!("card-{:08X}-{}-{}", serial, bucket_name, p.name))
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
