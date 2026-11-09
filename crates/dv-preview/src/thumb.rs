//! From JPEG bytes to a small, upright thumbnail.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader};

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

fn decode_upright(bytes: &[u8]) -> Result<DynamicImage, PreviewError> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let orientation = decoder
        .orientation()
        .map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|e| PreviewError::BadJpeg(e.to_string()))?;
    img.apply_orientation(orientation);
    Ok(img)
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
    let img = decode_upright(bytes)?;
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
    let img = decode_upright(jpeg)?;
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
}
