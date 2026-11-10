//! Turns a photo on a drive into a small thumbnail with as little IO as possible.

pub mod arw;
pub(crate) mod exif;
pub mod video;

use std::fmt;

#[derive(Debug)]
pub enum PreviewError {
    Io(std::io::Error),
    NotTiff,
    NoEmbeddedJpeg,
    BadJpeg(String),
    Unsupported(&'static str),
    /// A decoder this file needs is not installed (no Shell frame and no ffmpeg). Not a
    /// verdict on the file: installing the decoder fixes it.
    NoDecoder(&'static str),
    /// A decoder ran and could not read the file.
    Decode(String),
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreviewError::Io(e) => write!(f, "io: {e}"),
            PreviewError::NotTiff => write!(f, "not a TIFF container"),
            PreviewError::NoEmbeddedJpeg => write!(f, "no embedded JPEG preview"),
            PreviewError::BadJpeg(s) => write!(f, "bad JPEG: {s}"),
            PreviewError::Unsupported(what) => write!(f, "unsupported: {what}"),
            PreviewError::NoDecoder(what) => write!(f, "no decoder: {what}"),
            PreviewError::Decode(s) => write!(f, "decode failed: {s}"),
        }
    }
}

impl std::error::Error for PreviewError {}

impl From<std::io::Error> for PreviewError {
    fn from(e: std::io::Error) -> Self {
        PreviewError::Io(e)
    }
}

pub mod thumb;

pub use exif::CameraInfo;
pub use thumb::{THUMB_LONG_EDGE, THUMB_QUALITY, TILE_LONG_EDGE, Thumb};

use std::path::Path;

/// What kind of file `for_file` is looking at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Raw,
    Photo,
    Video,
}

/// A stored-size thumbnail for one file: ARW through its embedded preview, JPG by decoding
/// the file. Reads the ARW's header and preview only; streams the JPG through a buffered reader.
/// An ARW's preview JPEG has no EXIF, so the ARW's own IFD0 orientation turns it upright.
/// A video goes through the Windows Shell's thumbnailer, then ffmpeg (see `video`).
pub fn for_file(path: &Path, kind: Kind) -> Result<Thumb, PreviewError> {
    match kind {
        Kind::Raw => {
            let preview = arw::embedded_preview(path)?;
            thumb::make_with_orientation(&preview.jpeg, THUMB_LONG_EDGE, preview.orientation)
        }
        Kind::Photo => {
            let file = std::fs::File::open(path)?;
            let reader = std::io::BufReader::with_capacity(256 * 1024, file);
            thumb::make_from_reader(reader, THUMB_LONG_EDGE)
        }
        Kind::Video => video::thumbnail(path, THUMB_LONG_EDGE),
    }
}

/// Camera, lens and software from a file's EXIF. Reads only the head of the file (1 MiB of
/// an ARW, 256 KiB of a JPG); unparseable content gives the default, only IO fails.
pub fn camera_info(path: &Path, kind: Kind) -> Result<CameraInfo, PreviewError> {
    use std::io::Read;
    let limit: u64 = match kind {
        Kind::Raw => 1024 * 1024,
        Kind::Photo => 256 * 1024,
        Kind::Video => return Ok(CameraInfo::default()),
    };
    let mut head = Vec::new();
    std::fs::File::open(path)?
        .take(limit)
        .read_to_end(&mut head)?;
    Ok(match kind {
        Kind::Raw => exif::camera_info_from_tiff(&head),
        _ => exif::camera_info_from_jpeg(&head),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::{DynamicImage, ImageBuffer, Rgb};

    #[test]
    fn new_error_variants_display() {
        assert_eq!(
            PreviewError::NoDecoder("video").to_string(),
            "no decoder: video"
        );
        assert_eq!(
            PreviewError::Decode("ffmpeg failed: x".into()).to_string(),
            "decode failed: ffmpeg failed: x"
        );
    }

    #[test]
    fn a_portrait_arw_becomes_an_upright_thumb_via_the_ifd0_orientation() {
        // A 400x200 JPEG without EXIF, inside a TIFF whose IFD0 says orientation 6.
        let img = ImageBuffer::from_fn(400, 200, |_, _| Rgb([120u8, 60, 30]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, 90))
            .unwrap();
        let data = arw::tests::tiff_with_orientation(false, &jpeg.into_inner(), Some(6));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("portrait.ARW");
        std::fs::write(&p, data).unwrap();
        let t = for_file(&p, Kind::Raw).unwrap();
        assert_eq!((t.width, t.height), (200, 400));
    }
}
