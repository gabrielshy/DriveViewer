//! The visual system from the design spec: one dark neutral palette, one amber accent,
//! IBM Plex Sans for UI and IBM Plex Mono with tabular figures for numbers.

use std::sync::OnceLock;

use rune::{Color, TextStyle};

/// `#rrggbb` (sRGB) to Rune's linear-light `Color`. Rune's own `hex` is not re-exported at
/// the crate root in the pinned revision, so this crate carries the eight lines itself.
pub fn c(s: &str) -> Color {
    let h = s.strip_prefix('#').expect("palette hex starts with #");
    assert_eq!(h.len(), 6, "palette hex is #rrggbb: {s}");
    let ch = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).expect("palette hex digits");
    rgb([ch(0), ch(2), ch(4)])
}

/// sRGB bytes to Rune's linear-light `Color`.
pub fn rgb([r, g, b]: [u8; 3]) -> Color {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    Color {
        r: lin(r),
        g: lin(g),
        b: lin(b),
        a: 1.0,
    }
}

/// A photo-derived OKLab color for display. Only the Colors screen's swatches and color bars
/// use it: every other color comes from `palette()`.
pub fn lab(lab: [f32; 3]) -> Color {
    rgb(dv_preview::color::oklab_to_srgb(lab))
}

pub struct Palette {
    pub bg: Color,
    pub panel: Color,
    pub card: Color,
    pub raised: Color,
    pub border: Color,
    pub text: Color,
    pub text2: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_bg: Color,
    pub accent_border: Color,
    /// Two neutral tones for the tiles that stand in for thumbnails until Milestone 2.
    pub tile_a: Color,
    pub tile_b: Color,
    /// The scroll bar's thumb at rest; it turns `muted` under the pointer.
    pub scroll_thumb: Color,
    /// The translucent dark fill of controls laid over a thumbnail (the star button).
    pub overlay: Color,
    /// The Storage treemap's dump-day cells that match a project: amber-tinted fill and outline.
    pub dump_fill: Color,
    pub dump_outline: Color,
    /// Dark cell fills of the Storage treemap, cycled by column index.
    pub treemap: [Color; 6],
}

pub fn palette() -> &'static Palette {
    static P: OnceLock<Palette> = OnceLock::new();
    P.get_or_init(|| Palette {
        bg: c("#161616"),
        panel: c("#191919"),
        card: c("#1C1C1C"),
        raised: c("#222222"),
        border: c("#262626"),
        text: c("#ECEAE6"),
        text2: c("#A9A6A0"),
        muted: c("#8A8782"),
        accent: c("#E0A043"),
        accent_bg: c("#201D19"),
        accent_border: c("#4A3A22"),
        tile_a: c("#242424"),
        tile_b: c("#2A2A2A"),
        scroll_thumb: c("#6A6763"),
        overlay: c("#161616").alpha(0.72),
        dump_fill: c("#4A4038"),
        dump_outline: c("#7A5A2A"),
        treemap: [
            "#3A3A3A", "#343838", "#363A40", "#3A3436", "#2F3238", "#333333",
        ]
        .map(c),
    })
}

/// The five gray steps of a proportional bar (the Project rail's "Inside" bar), darkest last.
pub fn bar_grays() -> [Color; 5] {
    ["#6A6763", "#5B5955", "#4E4C49", "#434240", "#3A3938"].map(c)
}

pub const RADIUS_CONTROL: f32 = 3.0;
pub const RADIUS_CARD: f32 = 6.0;

pub const UI: TextStyle = TextStyle::new(13.0, 400.0);
pub const UI_MED: TextStyle = TextStyle::new(14.0, 500.0);
pub const UI_STRONG: TextStyle = TextStyle::new(15.0, 500.0);
pub const TITLE: TextStyle = TextStyle::new(20.0, 600.0).tracking(-0.2);
pub const H1: TextStyle = TextStyle::new(28.0, 600.0).tracking(-0.4);
pub const MONO: TextStyle = TextStyle::new(12.0, 400.0).mono().features("'tnum' 1");
pub const MONO_SMALL: TextStyle = TextStyle::new(11.0, 400.0).mono().features("'tnum' 1");

pub static FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/IBMPlexSans-Variable.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf"),
];

pub const FAMILIES: (&str, &str) = ("IBM Plex Sans", "IBM Plex Mono");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_color_is_opaque_and_dark_ui_reads_light_text() {
        let p = palette();
        for c in [
            p.bg,
            p.panel,
            p.card,
            p.raised,
            p.border,
            p.text,
            p.text2,
            p.muted,
            p.accent,
            p.accent_bg,
            p.accent_border,
            p.dump_fill,
            p.dump_outline,
        ]
        .into_iter()
        .chain(p.treemap)
        {
            assert_eq!(c.a, 1.0);
        }
        for c in p.treemap {
            assert!(p.text.luminance() > c.luminance() * 4.0);
        }
        assert!(p.text.luminance() > p.bg.luminance());
        assert!(p.muted.luminance() > p.border.luminance());
    }

    #[test]
    fn hex_parses_to_linear_light() {
        assert_eq!(c("#ffffff"), Color::WHITE);
        assert_eq!(c("#000000"), Color::BLACK);
        let mid = c("#808080");
        assert!(
            (mid.r - 0.2159).abs() < 0.001,
            "sRGB 128 is about 0.216 linear, got {}",
            mid.r
        );
    }

    #[test]
    fn fonts_are_embedded_and_named() {
        assert_eq!(FONTS.len(), 3);
        assert!(FONTS.iter().all(|f| f.len() > 100_000));
        assert_eq!(FAMILIES, ("IBM Plex Sans", "IBM Plex Mono"));
    }
}
