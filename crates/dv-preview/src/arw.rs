//! Sony ARW files are TIFF containers. IFD0 carries a full-size JPEG preview (1616 by 1080 on
//! the a7 IV) at tags 0x0201 (offset) and 0x0202 (length). Reading those two numbers and that
//! byte range gives a thumbnail-quality image for a few hundred kilobytes of IO, with no RAW
//! decoding at all.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::PreviewError;
use crate::exif::Endian;

const TAG_JPEG_OFFSET: u16 = 0x0201;
const TAG_JPEG_LENGTH: u16 = 0x0202;
/// Previews larger than this are not thumbnails; refuse rather than allocate.
const MAX_PREVIEW_BYTES: u32 = 64 * 1024 * 1024;

const TAG_ORIENTATION: u16 = 0x0112;

/// The embedded preview of an ARW and the orientation recorded in the ARW's own IFD0. Sony's
/// preview JPEG carries no EXIF, so a portrait frame needs `orientation` to be shown upright.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArwPreview {
    pub jpeg: Vec<u8>,
    /// EXIF orientation 1..=8, or `None` when absent or out of range.
    pub orientation: Option<u8>,
}

/// The embedded preview JPEG of the ARW at `path`.
pub fn embedded_jpeg(path: &Path) -> Result<Vec<u8>, PreviewError> {
    embedded_preview(path).map(|p| p.jpeg)
}

/// Same, from any seekable reader (tests build TIFFs in memory).
pub fn embedded_jpeg_from_reader<R: Read + Seek>(r: &mut R) -> Result<Vec<u8>, PreviewError> {
    embedded_preview_from_reader(r).map(|p| p.jpeg)
}

/// The embedded preview JPEG and IFD0 orientation of the ARW at `path`.
pub fn embedded_preview(path: &Path) -> Result<ArwPreview, PreviewError> {
    let mut r = BufReader::with_capacity(64 * 1024, File::open(path)?);
    embedded_preview_from_reader(&mut r)
}

/// Same, from any seekable reader.
pub fn embedded_preview_from_reader<R: Read + Seek>(r: &mut R) -> Result<ArwPreview, PreviewError> {
    let mut header = [0u8; 8];
    r.read_exact(&mut header)?;
    let endian = match &header[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return Err(PreviewError::NotTiff),
    };
    if endian.u16([header[2], header[3]]) != 42 {
        return Err(PreviewError::NotTiff);
    }
    let ifd0 = endian.u32([header[4], header[5], header[6], header[7]]) as u64;

    r.seek(SeekFrom::Start(ifd0))?;
    let mut count = [0u8; 2];
    r.read_exact(&mut count)?;
    let count = endian.u16(count) as usize;
    let mut entries = vec![0u8; 12 * count];
    r.read_exact(&mut entries)?;

    let mut offset: Option<u32> = None;
    let mut length: Option<u32> = None;
    let mut orientation: Option<u8> = None;
    for e in entries.as_chunks::<12>().0.iter() {
        let tag = endian.u16([e[0], e[1]]);
        let value = endian.u32([e[8], e[9], e[10], e[11]]);
        match tag {
            TAG_JPEG_OFFSET => offset = Some(value),
            TAG_JPEG_LENGTH => length = Some(value),
            TAG_ORIENTATION => {
                // SHORT: the value sits in the first two bytes of the value field.
                let v = endian.u16([e[8], e[9]]);
                orientation = u8::try_from(v).ok().filter(|v| (1..=8).contains(v));
            }
            _ => {}
        }
    }
    let (Some(offset), Some(length)) = (offset, length) else {
        return Err(PreviewError::NoEmbeddedJpeg);
    };
    if length == 0 || length > MAX_PREVIEW_BYTES {
        return Err(PreviewError::BadJpeg(format!("preview length {length}")));
    }

    r.seek(SeekFrom::Start(offset as u64))?;
    let mut jpeg = vec![0u8; length as usize];
    r.read_exact(&mut jpeg)?;
    if jpeg.len() < 2 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return Err(PreviewError::BadJpeg("missing SOI marker".into()));
    }
    Ok(ArwPreview { jpeg, orientation })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// A minimal TIFF: header, one IFD with the two JPEG tags, then the JPEG bytes.
    pub(crate) fn tiff(big_endian: bool, jpeg: &[u8]) -> Vec<u8> {
        tiff_with_orientation(big_endian, jpeg, None)
    }

    /// Same, with an optional 0x0112 Orientation SHORT entry after the JPEG tags.
    pub(crate) fn tiff_with_orientation(
        big_endian: bool,
        jpeg: &[u8],
        orientation: Option<u16>,
    ) -> Vec<u8> {
        let mut v = Vec::new();
        let u16b = |x: u16| {
            if big_endian {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let u32b = |x: u32| {
            if big_endian {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        v.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        v.extend_from_slice(&u16b(42));
        v.extend_from_slice(&u32b(8)); // IFD0 at byte 8
        let entries: u16 = if orientation.is_some() { 4 } else { 3 };
        let jpeg_offset: u32 = 8 + 2 + 12 * entries as u32 + 4;
        v.extend_from_slice(&u16b(entries));
        // 0x0100 ImageWidth, SHORT, 1, 1616 (a decoy tag before the ones we want)
        v.extend_from_slice(&u16b(0x0100));
        v.extend_from_slice(&u16b(3));
        v.extend_from_slice(&u32b(1));
        v.extend_from_slice(&u16b(1616));
        v.extend_from_slice(&u16b(0));
        // 0x0201 JPEGInterchangeFormat, LONG, 1, offset
        v.extend_from_slice(&u16b(TAG_JPEG_OFFSET));
        v.extend_from_slice(&u16b(4));
        v.extend_from_slice(&u32b(1));
        v.extend_from_slice(&u32b(jpeg_offset));
        // 0x0202 JPEGInterchangeFormatLength, LONG, 1, len
        v.extend_from_slice(&u16b(TAG_JPEG_LENGTH));
        v.extend_from_slice(&u16b(4));
        v.extend_from_slice(&u32b(1));
        v.extend_from_slice(&u32b(jpeg.len() as u32));
        if let Some(o) = orientation {
            // 0x0112 Orientation, SHORT, 1, value in the first two bytes
            v.extend_from_slice(&u16b(TAG_ORIENTATION));
            v.extend_from_slice(&u16b(3));
            v.extend_from_slice(&u32b(1));
            v.extend_from_slice(&u16b(o));
            v.extend_from_slice(&u16b(0));
        }
        v.extend_from_slice(&u32b(0)); // next IFD: none
        assert_eq!(v.len() as u32, jpeg_offset);
        v.extend_from_slice(jpeg);
        v
    }

    const FAKE_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0xFF, 0xD9,
    ];

    #[test]
    fn little_endian_tiff_yields_the_embedded_bytes() {
        let data = tiff(false, FAKE_JPEG);
        let got = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(got, FAKE_JPEG);
    }

    #[test]
    fn big_endian_tiff_yields_the_embedded_bytes() {
        let data = tiff(true, FAKE_JPEG);
        let got = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(got, FAKE_JPEG);
    }

    #[test]
    fn not_a_tiff_is_rejected() {
        let err = embedded_jpeg_from_reader(&mut Cursor::new(b"RIFF....".to_vec())).unwrap_err();
        assert!(matches!(err, PreviewError::NotTiff));
    }

    #[test]
    fn tiff_without_preview_tags_is_rejected() {
        let mut data = tiff(false, FAKE_JPEG);
        // Overwrite the 0x0201 tag id with an unrelated tag so no preview is found.
        let tag_pos = 8 + 2 + 12; // second entry
        data[tag_pos..tag_pos + 2].copy_from_slice(&0x0111u16.to_le_bytes());
        let err = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap_err();
        assert!(matches!(err, PreviewError::NoEmbeddedJpeg));
    }

    #[test]
    fn preview_that_is_not_jpeg_is_rejected() {
        let data = tiff(false, &[0x00, 0x11, 0x22, 0x33]);
        let err = embedded_jpeg_from_reader(&mut Cursor::new(data)).unwrap_err();
        assert!(matches!(err, PreviewError::BadJpeg(_)));
    }

    #[test]
    fn file_path_variant_reads_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.ARW");
        std::fs::write(&p, tiff(false, FAKE_JPEG)).unwrap();
        assert_eq!(embedded_jpeg(&p).unwrap(), FAKE_JPEG);
    }

    #[test]
    fn orientation_is_read_from_ifd0_in_both_byte_orders() {
        for big in [false, true] {
            let data = tiff_with_orientation(big, FAKE_JPEG, Some(6));
            let p = embedded_preview_from_reader(&mut Cursor::new(data)).unwrap();
            assert_eq!(p.orientation, Some(6));
            assert_eq!(p.jpeg, FAKE_JPEG);
        }
    }

    #[test]
    fn orientation_is_none_when_absent_or_out_of_range() {
        let p = embedded_preview_from_reader(&mut Cursor::new(tiff(false, FAKE_JPEG))).unwrap();
        assert_eq!(p.orientation, None);
        let data = tiff_with_orientation(false, FAKE_JPEG, Some(9));
        let p = embedded_preview_from_reader(&mut Cursor::new(data)).unwrap();
        assert_eq!(p.orientation, None);
    }
}
