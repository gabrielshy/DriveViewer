//! Dominant colors of an image in OKLab. Pure: bytes in, five weighted color slots out.

/// Number of color slots returned.
pub const SLOTS: usize = 5;

const MAX_SAMPLES: usize = 4096;
const ITERATIONS: usize = 8;
const SEED_QUANTILES: [f32; SLOTS] = [0.10, 0.30, 0.50, 0.70, 0.90];

/// One cluster center in OKLab with the share of sampled pixels that fall in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorSlot {
    pub l: f32,
    pub a: f32,
    pub b: f32,
    pub weight: f32,
}

impl ColorSlot {
    const EMPTY: ColorSlot = ColorSlot {
        l: 0.0,
        a: 0.0,
        b: 0.0,
        weight: 0.0,
    };
}

fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB bytes to OKLab `[l, a, b]` (Björn Ottosson's matrices).
pub fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// OKLab `[l, a, b]` to sRGB bytes, clamped to the gamut.
pub fn oklab_to_srgb([l, a, b]: [f32; 3]) -> [u8; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    let to_byte = |c: f32| (linear_to_srgb(c) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to_byte(r), to_byte(g), to_byte(bl)]
}

/// Euclidean distance in OKLab between a slot's center and a color.
pub fn distance(a: &ColorSlot, lab: [f32; 3]) -> f32 {
    let (dl, da, db) = (a.l - lab[0], a.a - lab[1], a.b - lab[2]);
    (dl * dl + da * da + db * db).sqrt()
}

fn dist2(p: [f32; 3], c: [f32; 3]) -> f32 {
    let (dl, da, db) = (p[0] - c[0], p[1] - c[1], p[2] - c[2]);
    dl * dl + da * da + db * db
}

/// Five dominant colors of straight-alpha RGBA pixels (alpha ignored), heaviest first.
/// Samples at most 4,096 pixels on a regular stride, then runs 8 rounds of k-means seeded at
/// luminance quantiles, so the same input always gives the same output. Empty clusters have
/// weight 0 and sort last; a missing or short buffer gives five zero-weight slots.
pub fn dominant_colors(rgba: &[u8], width: u32, height: u32) -> [ColorSlot; SLOTS] {
    let declared = (width as usize).saturating_mul(height as usize);
    let pixels = declared.min(rgba.len() / 4);
    if pixels == 0 {
        return [ColorSlot::EMPTY; SLOTS];
    }
    let stride = pixels.div_ceil(MAX_SAMPLES);
    let samples: Vec<[f32; 3]> = (0..pixels)
        .step_by(stride)
        .map(|i| srgb_to_oklab(rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2]))
        .collect();
    let n = samples.len();

    let mut by_l: Vec<[f32; 3]> = samples.clone();
    by_l.sort_by(|x, y| x[0].total_cmp(&y[0]));
    let mut centers = [[0.0f32; 3]; SLOTS];
    for (c, q) in centers.iter_mut().zip(SEED_QUANTILES) {
        let idx = ((n as f32 * q) as usize).min(n - 1);
        *c = by_l[idx];
    }

    let assign = |centers: &[[f32; 3]; SLOTS], p: [f32; 3]| -> usize {
        let mut best = 0;
        let mut best_d = f32::INFINITY;
        for (k, c) in centers.iter().enumerate() {
            let d = dist2(p, *c);
            if d < best_d {
                best_d = d;
                best = k;
            }
        }
        best
    };

    for _ in 0..ITERATIONS {
        let mut sums = [[0.0f64; 3]; SLOTS];
        let mut counts = [0usize; SLOTS];
        for &p in &samples {
            let k = assign(&centers, p);
            counts[k] += 1;
            for (s, v) in sums[k].iter_mut().zip(p) {
                *s += v as f64;
            }
        }
        for k in 0..SLOTS {
            if counts[k] > 0 {
                let c = counts[k] as f64;
                centers[k] = [
                    (sums[k][0] / c) as f32,
                    (sums[k][1] / c) as f32,
                    (sums[k][2] / c) as f32,
                ];
            }
        }
    }
    // Final counts against the final centers.
    let mut counts = [0usize; SLOTS];
    for &p in &samples {
        counts[assign(&centers, p)] += 1;
    }

    let mut out = [ColorSlot::EMPTY; SLOTS];
    for k in 0..SLOTS {
        if counts[k] > 0 {
            out[k] = ColorSlot {
                l: centers[k][0],
                a: centers[k][1],
                b: centers[k][2],
                weight: counts[k] as f32 / n as f32,
            };
        }
    }
    out.sort_by(|x, y| y.weight.total_cmp(&x.weight));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        px.iter()
            .copied()
            .cycle()
            .take((w * h * 4) as usize)
            .collect()
    }

    fn near(slot: &ColorSlot, rgb: [u8; 3]) -> bool {
        distance(slot, srgb_to_oklab(rgb[0], rgb[1], rgb[2])) < 0.02
    }

    #[test]
    fn half_red_half_blue_gives_two_slots() {
        let (w, h) = (64u32, 64u32);
        let mut buf = Vec::new();
        for y in 0..h {
            for _ in 0..w {
                buf.extend_from_slice(if y < h / 2 {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        let s = dominant_colors(&buf, w, h);
        assert!((s[0].weight - 0.5).abs() < 0.02, "{s:?}");
        assert!((s[1].weight - 0.5).abs() < 0.02, "{s:?}");
        let red = near(&s[0], [255, 0, 0]) || near(&s[1], [255, 0, 0]);
        let blue = near(&s[0], [0, 0, 255]) || near(&s[1], [0, 0, 255]);
        assert!(red && blue, "{s:?}");
        for slot in &s[2..] {
            assert!(slot.weight < 0.02, "{s:?}");
        }
        let total: f32 = s.iter().map(|x| x.weight).sum();
        assert!((total - 1.0).abs() < 1e-4);
    }

    #[test]
    fn flat_gray_gives_one_slot() {
        let s = dominant_colors(&solid(32, 32, [128, 128, 128, 255]), 32, 32);
        assert!((s[0].weight - 1.0).abs() < 1e-4);
        assert!(near(&s[0], [128, 128, 128]));
        for slot in &s[1..] {
            assert_eq!(slot.weight, 0.0);
        }
    }

    #[test]
    fn deterministic() {
        let buf: Vec<u8> = (0..100 * 100 * 4).map(|i| (i * 37 % 251) as u8).collect();
        assert_eq!(
            dominant_colors(&buf, 100, 100),
            dominant_colors(&buf, 100, 100)
        );
    }

    #[test]
    fn white_and_black_lightness() {
        assert!((srgb_to_oklab(255, 255, 255)[0] - 1.0).abs() < 0.01);
        assert!(srgb_to_oklab(0, 0, 0)[0].abs() < 0.01);
    }

    #[test]
    fn srgb_round_trip() {
        for rgb in [
            [255u8, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [128, 128, 128],
            [224, 172, 105],
        ] {
            let back = oklab_to_srgb(srgb_to_oklab(rgb[0], rgb[1], rgb[2]));
            for i in 0..3 {
                assert!(
                    (back[i] as i32 - rgb[i] as i32).abs() <= 2,
                    "{rgb:?} -> {back:?}"
                );
            }
        }
    }

    #[test]
    fn empty_and_short_buffers_do_not_panic() {
        for s in [
            dominant_colors(&[], 0, 0),
            dominant_colors(&[], 10, 10),
            dominant_colors(&[1, 2, 3], 10, 10),
        ] {
            assert!(s.iter().all(|x| x.weight == 0.0));
        }
    }

    #[test]
    fn a_full_size_buffer_runs() {
        let (w, h) = (4000u32, 3000u32);
        let buf: Vec<u8> = (0..(w * h * 4) as usize).map(|i| (i % 253) as u8).collect();
        let s = dominant_colors(&buf, w, h);
        let total: f32 = s.iter().map(|x| x.weight).sum();
        assert!((total - 1.0).abs() < 1e-4);
    }
}
