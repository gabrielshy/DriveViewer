//! From JPEG bytes to a small, upright thumbnail.

use std::io::{BufRead, Cursor, Read, Seek, SeekFrom};

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer, ImageDecoder, ImageReader, Rgb};

use crate::PreviewError;

/// Longest side of the thumbnail stored on disk.
pub const THUMB_LONG_EDGE: u32 = 512;
/// JPEG quality of the stored thumbnail.
pub const THUMB_QUALITY: u8 = 82;
/// Longest side of the RGBA tile handed to the UI for a contact sheet.
pub const TILE_LONG_EDGE: u32 = 192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// `fallback` (EXIF 1..=8) applies only when the image carries no orientation of its own.
fn fallback_orientation(fallback: Option<u8>) -> Orientation {
    fallback
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms)
}

fn decode_upright(bytes: &[u8], fallback: Option<u8>) -> Result<DynamicImage, PreviewError> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    // `orientation()` reports NoTransforms both for "no EXIF" and for an explicit 1, so read
    // the EXIF chunk itself to decide whether the fallback applies.
    let orientation = decoder
        .exif_metadata()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?
        .and_then(|chunk| Orientation::from_exif_chunk(&chunk))
        .unwrap_or_else(|| fallback_orientation(fallback));
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Decode at the smallest DCT scale (1, 1/2, 1/4, 1/8) that keeps the longer side at or above
/// `long_edge`, then turn upright. Far less work and memory than a full-size decode.
pub(crate) fn decode_scaled(
    r: impl Read,
    long_edge: u32,
    fallback: Option<u8>,
) -> Result<DynamicImage, PreviewError> {
    let bad = |e: jpeg_decoder::Error| PreviewError::BadJpeg(e.to_string());
    let mut decoder = jpeg_decoder::Decoder::new(r);
    decoder.read_info().map_err(bad)?;
    let info = decoder
        .info()
        .ok_or(PreviewError::BadJpeg("no frame info".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w == 0 || h == 0 {
        return Err(PreviewError::BadJpeg("empty image".into()));
    }
    let target = long_edge.min(u32::from(u16::MAX));
    let (tw, th) = if w >= h {
        (target, (target * h).div_ceil(w).max(1))
    } else {
        ((target * w).div_ceil(h).max(1), target)
    };
    decoder.scale(tw as u16, th as u16).map_err(bad)?;
    let pixels = decoder.decode().map_err(bad)?;
    let out = decoder
        .info()
        .ok_or(PreviewError::BadJpeg("no frame info".into()))?;
    let (ow, oh) = (u32::from(out.width), u32::from(out.height));
    let mismatch = || PreviewError::BadJpeg("unexpected pixel buffer size".into());
    let mut img = match out.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            DynamicImage::ImageRgb8(ImageBuffer::from_raw(ow, oh, pixels).ok_or_else(mismatch)?)
        }
        jpeg_decoder::PixelFormat::L8 => {
            DynamicImage::ImageLuma8(ImageBuffer::from_raw(ow, oh, pixels).ok_or_else(mismatch)?)
        }
        jpeg_decoder::PixelFormat::CMYK32 => {
            // jpeg-decoder 0.3 already un-inverts Adobe CMYK (its color_convert_line_cmyk
            // writes 255 - c etc.), so these are standard CMYK values where 0 means no ink:
            // R = (255 - c) * (255 - k) / 255, and likewise G from m and B from y.
            // Untested on a real CMYK file: no fixture is available.
            let rgb: Vec<u8> = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| {
                    let k = 255 - u32::from(p[3]);
                    [0, 1, 2].map(|i| ((255 - u32::from(p[i])) * k / 255) as u8)
                })
                .collect();
            DynamicImage::ImageRgb8(ImageBuffer::from_raw(ow, oh, rgb).ok_or_else(mismatch)?)
        }
        jpeg_decoder::PixelFormat::L16 => {
            return Err(PreviewError::Unsupported("16-bit JPEG"));
        }
    };
    let orientation = decoder
        .exif_data()
        .and_then(crate::exif::orientation)
        .or(fallback)
        .and_then(Orientation::from_exif);
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img)
}

/// Fast path first; anything `jpeg-decoder` rejects goes through the general decoder.
fn decode_for_thumb(
    bytes: &[u8],
    long_edge: u32,
    fallback: Option<u8>,
) -> Result<DynamicImage, PreviewError> {
    decode_scaled(Cursor::new(bytes), long_edge, fallback).or_else(|e| {
        log_fallback(&e);
        decode_upright(bytes, fallback)
    })
}

thread_local! {
    static FALLBACK_LOGGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Under `DV_TIMING`, say once per thread why the scaled decoder was skipped.
fn log_fallback(e: &PreviewError) {
    if std::env::var_os("DV_TIMING").is_some() && !FALLBACK_LOGGED.replace(true) {
        eprintln!("dv: scaled JPEG decode fell back to full decoder: {e}");
    }
}

fn shrink(img: &DynamicImage, long_edge: u32) -> DynamicImage {
    if img.width().max(img.height()) <= long_edge {
        return img.clone();
    }
    // `thumbnail` is a fast box-filter downscale that keeps the aspect ratio within the box.
    img.thumbnail(long_edge, long_edge)
}

/// Decode, turn upright, shrink to `long_edge` on the longer side, re-encode as JPEG.
pub fn make(bytes: &[u8], long_edge: u32) -> Result<Thumb, PreviewError> {
    make_with_orientation(bytes, long_edge, None)
}

/// Like `make`, but if the JPEG has no EXIF orientation of its own, `fallback` (EXIF 1..=8,
/// e.g. from an ARW's IFD0) turns it upright instead.
pub(crate) fn make_with_orientation(
    bytes: &[u8],
    long_edge: u32,
    fallback: Option<u8>,
) -> Result<Thumb, PreviewError> {
    finish(decode_for_thumb(bytes, long_edge, fallback)?, long_edge)
}

/// Like `make`, but streams from a reader so a large file is never held whole in memory.
/// If the scaled decoder rejects the stream, rewinds and uses the full decoder on the rest.
pub fn make_from_reader<R: BufRead + Seek>(
    mut r: R,
    long_edge: u32,
) -> Result<Thumb, PreviewError> {
    let img = match decode_scaled(&mut r, long_edge, None) {
        Ok(img) => img,
        Err(e) => {
            log_fallback(&e);
            r.seek(SeekFrom::Start(0))?;
            let mut bytes = Vec::new();
            r.read_to_end(&mut bytes)?;
            decode_upright(&bytes, None)?
        }
    };
    finish(img, long_edge)
}

/// Raw 8-bit RGB pixels (row-major, `width * height * 3` bytes) to a stored thumbnail: shrunk
/// to `THUMB_LONG_EDGE` if larger, JPEG at `THUMB_QUALITY`.
pub fn encode_rgb(width: u32, height: u32, rgb: Vec<u8>) -> Result<Thumb, PreviewError> {
    let buf: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, rgb)
        .ok_or_else(|| PreviewError::BadJpeg("RGB buffer does not match its size".into()))?;
    finish(DynamicImage::ImageRgb8(buf), THUMB_LONG_EDGE)
}

fn finish(img: DynamicImage, long_edge: u32) -> Result<Thumb, PreviewError> {
    let small = shrink(&img, long_edge);
    let mut out = Cursor::new(Vec::with_capacity(64 * 1024));
    small
        .to_rgb8()
        .write_with_encoder(JpegEncoder::new_with_quality(&mut out, THUMB_QUALITY))
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    Ok(Thumb {
        width: small.width(),
        height: small.height(),
        jpeg: out.into_inner(),
    })
}

/// Decode a (thumbnail) JPEG to straight-alpha RGBA shrunk to `long_edge`, for the GPU.
pub fn tile_rgba(jpeg: &[u8], long_edge: u32) -> Result<(u32, u32, Vec<u8>), PreviewError> {
    let img = decode_for_thumb(jpeg, long_edge, None)?;
    let small = shrink(&img, long_edge).to_rgba8();
    let (w, h) = small.dimensions();
    Ok((w, h, small.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};

    /// A w by h test photo: red on the left half, blue on the right, as JPEG bytes.
    fn photo(w: u32, h: u32) -> Vec<u8> {
        let img = ImageBuffer::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgb([220u8, 30, 30])
            } else {
                Rgb([30u8, 30, 220])
            }
        });
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_with_encoder(JpegEncoder::new_with_quality(&mut out, 90))
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn landscape_shrinks_to_the_long_edge_and_keeps_aspect() {
        let t = make(&photo(1616, 1080), 512).unwrap();
        assert_eq!((t.width, t.height), (512, 342));
        assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
        assert!(
            t.jpeg.len() < 60_000,
            "512 px thumb should be small, got {} bytes",
            t.jpeg.len()
        );
    }

    #[test]
    fn portrait_shrinks_on_its_height() {
        let t = make(&photo(1080, 1616), 512).unwrap();
        assert_eq!((t.width, t.height), (342, 512));
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let t = make(&photo(300, 200), 512).unwrap();
        assert_eq!((t.width, t.height), (300, 200));
    }

    #[test]
    fn encode_rgb_shrinks_raw_pixels_to_the_stored_size() {
        let t = encode_rgb(1024, 576, vec![90u8; 1024 * 576 * 3]).unwrap();
        assert_eq!((t.width, t.height), (512, 288));
        assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
        assert!(encode_rgb(10, 10, vec![0u8; 5]).is_err());
    }

    #[test]
    fn garbage_is_a_bad_jpeg_error() {
        let err = make(b"not a jpeg at all", 512).unwrap_err();
        assert!(matches!(err, PreviewError::BadJpeg(_)));
    }

    #[test]
    fn tile_rgba_is_straight_alpha_at_the_tile_size_with_the_colors_in_place() {
        let t = make(&photo(1616, 1080), 512).unwrap();
        let (w, h, rgba) = tile_rgba(&t.jpeg, 192).unwrap();
        assert_eq!((w, h), (192, 128));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        let px = |x: u32, y: u32| &rgba[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize];
        let left = px(10, 64);
        let right = px(180, 64);
        assert!(left[0] > 150 && left[2] < 90, "left is red: {left:?}");
        assert!(right[2] > 150 && right[0] < 90, "right is blue: {right:?}");
        assert_eq!(left[3], 255);
    }

    #[test]
    fn decode_scaled_picks_a_reduced_scale_above_the_long_edge() {
        let img = decode_scaled(Cursor::new(photo(4000, 3000)), 512, None).unwrap();
        let long = img.width().max(img.height());
        assert!((512..=1000).contains(&long), "long side {long}");
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let l = rgb.get_pixel(w / 8, h / 2);
        let r = rgb.get_pixel(w - w / 8, h / 2);
        assert!(l[0] > 150 && l[2] < 90, "left red: {l:?}");
        assert!(r[2] > 150 && r[0] < 90, "right blue: {r:?}");
    }

    #[test]
    fn make_from_a_large_jpeg_is_exactly_512_by_384() {
        let t = make(&photo(4000, 3000), 512).unwrap();
        assert_eq!((t.width, t.height), (512, 384));
        assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
    }

    #[test]
    fn decode_scaled_rejects_garbage() {
        assert!(decode_scaled(Cursor::new(b"nope"), 512, None).is_err());
    }

    #[test]
    fn reader_matches_make_on_a_large_jpeg() {
        let bytes = photo(4000, 3000);
        let t = make_from_reader(Cursor::new(bytes), 512).unwrap();
        assert_eq!((t.width, t.height), (512, 384));
    }

    #[test]
    fn reader_falls_back_to_the_full_decoder_after_seeking_back() {
        let img = ImageBuffer::from_fn(64, 32, |_, _| Rgb([10u8, 200, 10]));
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let t = make_from_reader(Cursor::new(png.into_inner()), 512).unwrap();
        assert_eq!((t.width, t.height), (64, 32));
    }

    #[test]
    fn reader_rejects_garbage() {
        let err = make_from_reader(Cursor::new(b"not a jpeg at all".to_vec()), 512).unwrap_err();
        assert!(matches!(err, PreviewError::BadJpeg(_)));
    }

    #[test]
    fn exif_orientation_6_rotates_end_to_end() {
        let jpeg = photo(400, 200);
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&6u16.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let mut seg = b"Exif\0\0".to_vec();
        seg.extend_from_slice(&tiff);
        let len = (seg.len() + 2) as u16;
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE1];
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.extend_from_slice(&seg);
        bytes.extend_from_slice(&jpeg[2..]);
        let t = make(&bytes, 512).unwrap();
        assert_eq!((t.width, t.height), (200, 400));
    }

    #[test]
    fn decode_scaled_leaves_a_small_image_alone() {
        let img = decode_scaled(Cursor::new(photo(300, 200)), 512, None).unwrap();
        assert_eq!((img.width(), img.height()), (300, 200));
    }

    #[test]
    fn fallback_orientation_rotates_a_jpeg_without_exif() {
        let t = make_with_orientation(&photo(400, 200), 512, Some(6)).unwrap();
        assert_eq!((t.width, t.height), (200, 400));
        let t = make_with_orientation(&photo(400, 200), 512, None).unwrap();
        assert_eq!((t.width, t.height), (400, 200));
    }

    #[test]
    fn fallback_orientation_applies_on_the_full_decoder_path() {
        let img = ImageBuffer::from_fn(64, 32, |_, _| Rgb([10u8, 200, 10]));
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let t = make_with_orientation(&png.into_inner(), 512, Some(8)).unwrap();
        assert_eq!((t.width, t.height), (32, 64));
    }
}
