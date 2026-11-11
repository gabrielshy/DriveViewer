//! Just enough EXIF to turn a decoded JPEG upright: the Orientation tag of IFD0.

#[derive(Clone, Copy)]
pub(crate) enum Endian {
    Little,
    Big,
}

impl Endian {
    pub(crate) fn u16(self, b: [u8; 2]) -> u16 {
        match self {
            Endian::Little => u16::from_le_bytes(b),
            Endian::Big => u16::from_be_bytes(b),
        }
    }
    pub(crate) fn u32(self, b: [u8; 4]) -> u32 {
        match self {
            Endian::Little => u32::from_le_bytes(b),
            Endian::Big => u32::from_be_bytes(b),
        }
    }
}

const TAG_ORIENTATION: u16 = 0x0112;

/// The Orientation value (1..=8) from a raw EXIF payload (the TIFF container after the
/// `Exif\0\0` header), or `None` when absent or malformed.
pub(crate) fn orientation(exif: &[u8]) -> Option<u8> {
    let endian = match exif.get(0..2)? {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    let u16_at = |o: usize| Some(endian.u16(exif.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(endian.u32(exif.get(o..o + 4)?.try_into().ok()?));
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = u32_at(4)? as usize;
    let count = u16_at(ifd0)? as usize;
    for i in 0..count {
        let e = ifd0 + 2 + 12 * i;
        if u16_at(e)? == TAG_ORIENTATION {
            let v = u16_at(e + 8)?;
            return u8::try_from(v).ok().filter(|v| (1..=8).contains(v));
        }
    }
    None
}

/// Camera make, model, lens and the software that last wrote the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CameraInfo {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
}

const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_SOFTWARE: u16 = 0x0131;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_LENS_MODEL: u16 = 0xA434;
const TYPE_ASCII: u16 = 2;

/// One IFD entry: tag, type, count and the raw 4-byte value field (offset into the TIFF
/// when the value does not fit).
struct Entry {
    tag: u16,
    ty: u16,
    count: u32,
    field: [u8; 4],
}

fn tiff_endian(tiff: &[u8]) -> Option<Endian> {
    let endian = match tiff.get(0..2)? {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return None,
    };
    let magic = endian.u16(tiff.get(2..4)?.try_into().ok()?);
    (magic == 42).then_some(endian)
}

/// The entries of the IFD at `offset`; stops at the first entry that falls outside the buffer.
fn ifd_entries(tiff: &[u8], endian: Endian, offset: usize) -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(count) = offset
        .checked_add(2)
        .and_then(|end| tiff.get(offset..end))
        .map(|b| endian.u16([b[0], b[1]]) as usize)
    else {
        return out;
    };
    for i in 0..count {
        let start = offset + 2 + 12 * i;
        let Some(b) = tiff.get(start..start + 12) else {
            break;
        };
        out.push(Entry {
            tag: endian.u16([b[0], b[1]]),
            ty: endian.u16([b[2], b[3]]),
            count: endian.u32([b[4], b[5], b[6], b[7]]),
            field: [b[8], b[9], b[10], b[11]],
        });
    }
    out
}

fn read_ascii(tiff: &[u8], endian: Endian, e: &Entry) -> Option<String> {
    if e.ty != TYPE_ASCII {
        return None;
    }
    let len = e.count as usize;
    let bytes = if len <= 4 {
        &e.field[..len]
    } else {
        let off = endian.u32(e.field) as usize;
        tiff.get(off..off.checked_add(len)?)?
    };
    clean_ascii(bytes)
}

/// Longest text `clean_ascii` keeps, in characters.
const MAX_ASCII_CHARS: usize = 128;

/// An EXIF ASCII value as display text: cut at the first NUL, control characters dropped,
/// trimmed, and at most `MAX_ASCII_CHARS` characters. `None` when nothing is left.
fn clean_ascii(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    let text: String = String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text: String = text.trim().chars().take(MAX_ASCII_CHARS).collect();
    let text = text.trim_end();
    (!text.is_empty()).then(|| text.to_string())
}

/// Make, Model and Software from IFD0, and LensModel from the EXIF sub-IFD, of a TIFF
/// container (an ARW file, or the payload of a JPEG's `Exif\0\0` APP1). Never panics.
pub fn camera_info_from_tiff(tiff: &[u8]) -> CameraInfo {
    let mut info = CameraInfo::default();
    let Some(endian) = tiff_endian(tiff) else {
        return info;
    };
    let Some(ifd0) = tiff
        .get(4..8)
        .map(|b| endian.u32([b[0], b[1], b[2], b[3]]) as usize)
    else {
        return info;
    };
    let mut exif_ifd = None;
    for e in ifd_entries(tiff, endian, ifd0) {
        match e.tag {
            TAG_MAKE => info.make = info.make.or_else(|| read_ascii(tiff, endian, &e)),
            TAG_MODEL => info.model = info.model.or_else(|| read_ascii(tiff, endian, &e)),
            TAG_SOFTWARE => info.software = info.software.or_else(|| read_ascii(tiff, endian, &e)),
            TAG_EXIF_IFD => exif_ifd = exif_ifd.or(Some(endian.u32(e.field) as usize)),
            _ => {}
        }
    }
    if let Some(off) = exif_ifd {
        info.lens = ifd_entries(tiff, endian, off)
            .iter()
            .find(|e| e.tag == TAG_LENS_MODEL)
            .and_then(|e| read_ascii(tiff, endian, e));
    }
    info
}

/// Camera info from a JPEG's EXIF APP1 segment, or the default when there is none.
pub fn camera_info_from_jpeg(jpeg: &[u8]) -> CameraInfo {
    if jpeg.get(0..2) != Some(&[0xFF, 0xD8]) {
        return CameraInfo::default();
    }
    let mut pos = 2;
    while let Some(head) = jpeg.get(pos..pos + 4) {
        if head[0] != 0xFF {
            break;
        }
        let marker = head[1];
        if marker == 0xFF {
            pos += 1; // fill byte
            continue;
        }
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            pos += 2; // length-less markers
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break; // image data / end: no more headers
        }
        let len = u16::from_be_bytes([head[2], head[3]]) as usize;
        if len < 2 {
            break;
        }
        if marker == 0xE1
            && let Some(seg) = jpeg.get(pos + 4..pos + 2 + len)
            && let Some(tiff) = seg.strip_prefix(b"Exif\0\0")
        {
            return camera_info_from_tiff(tiff);
        }
        pos += 2 + len;
    }
    CameraInfo::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(big: bool, tag: u16, value: u16) -> Vec<u8> {
        let w16 = |x: u16| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let w32 = |x: u32| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let mut v = Vec::new();
        v.extend_from_slice(if big { b"MM" } else { b"II" });
        v.extend_from_slice(&w16(42));
        v.extend_from_slice(&w32(8));
        v.extend_from_slice(&w16(1));
        v.extend_from_slice(&w16(tag));
        v.extend_from_slice(&w16(3));
        v.extend_from_slice(&w32(1));
        v.extend_from_slice(&w16(value));
        v.extend_from_slice(&[0, 0]);
        v.extend_from_slice(&w32(0));
        v
    }

    #[test]
    fn ascii_values_cut_at_nul_drop_controls_and_cap() {
        assert_eq!(
            clean_ascii(b"ILCE-7M4 v3.01\0garbage after"),
            Some("ILCE-7M4 v3.01".to_string())
        );
        assert_eq!(
            clean_ascii(b" Light\x07room\x1b\r\n "),
            Some("Lightroom".to_string())
        );
        assert_eq!(clean_ascii(b"\0abc"), None);
        assert_eq!(clean_ascii(b"\x01\x02 "), None);
        let long = vec![b'x'; 500];
        assert_eq!(clean_ascii(&long).unwrap().chars().count(), MAX_ASCII_CHARS);
    }

    #[test]
    fn little_endian_orientation() {
        assert_eq!(orientation(&payload(false, 0x0112, 6)), Some(6));
    }

    #[test]
    fn big_endian_orientation() {
        assert_eq!(orientation(&payload(true, 0x0112, 6)), Some(6));
    }

    #[test]
    fn missing_tag_is_none() {
        assert_eq!(orientation(&payload(false, 0x0100, 6)), None);
    }

    #[test]
    fn out_of_range_value_is_none() {
        assert_eq!(orientation(&payload(false, 0x0112, 9)), None);
    }

    #[test]
    fn garbage_is_none() {
        assert_eq!(orientation(b"garbage bytes here"), None);
        assert_eq!(orientation(&[]), None);
        assert_eq!(orientation(b"II*\0\xff\xff\xff\xff"), None);
    }

    // ---- camera info ----

    struct Ent {
        tag: u16,
        ty: u16,
        count: u32,
        val: Vec<u8>, // inline bytes (<=4) or the out-of-line payload
        sub: bool,    // value is the offset of the sub-IFD, patched in
    }

    fn ascii(tag: u16, s: &str) -> Ent {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        Ent {
            tag,
            ty: 2,
            count: v.len() as u32,
            val: v,
            sub: false,
        }
    }

    /// TIFF with IFD0 (Make, Model, Software, optional EXIF pointer) and an EXIF sub-IFD
    /// (LensModel). Out-of-line ASCII goes after both IFDs.
    fn camera_tiff(big: bool, make: &str, with_lens: bool) -> Vec<u8> {
        let w16 = |x: u16| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let w32 = |x: u32| {
            if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            }
        };
        let mut ifd0 = vec![
            ascii(0x010F, make),
            ascii(0x0110, "ILCE-7M4"),
            ascii(0x0131, "Lightroom"),
        ];
        if with_lens {
            ifd0.push(Ent {
                tag: 0x8769,
                ty: 4,
                count: 1,
                val: vec![],
                sub: true,
            });
        }
        let sub = if with_lens {
            vec![ascii(0xA434, "FE 70-200mm F2.8 GM OSS II")]
        } else {
            vec![]
        };
        let ifd0_len = 2 + 12 * ifd0.len() + 4;
        let sub_off = 8 + ifd0_len;
        let sub_len = if with_lens { 2 + 12 * sub.len() + 4 } else { 0 };
        let mut data_off = sub_off + sub_len;
        let mut tail = Vec::new();
        let mut out = Vec::new();
        out.extend_from_slice(if big { b"MM" } else { b"II" });
        out.extend_from_slice(&w16(42));
        out.extend_from_slice(&w32(8));
        for (ents, last) in [(&ifd0, true), (&sub, false)] {
            if !last && !with_lens {
                continue;
            }
            out.extend_from_slice(&w16(ents.len() as u16));
            for e in ents.iter() {
                out.extend_from_slice(&w16(e.tag));
                out.extend_from_slice(&w16(e.ty));
                out.extend_from_slice(&w32(e.count));
                if e.sub {
                    out.extend_from_slice(&w32(sub_off as u32));
                } else if e.val.len() <= 4 {
                    let mut f = e.val.clone();
                    f.resize(4, 0);
                    out.extend_from_slice(&f);
                } else {
                    out.extend_from_slice(&w32(data_off as u32));
                    data_off += e.val.len();
                    tail.extend_from_slice(&e.val);
                }
            }
            out.extend_from_slice(&w32(0));
        }
        out.extend_from_slice(&tail);
        out
    }

    fn all_four() -> CameraInfo {
        CameraInfo {
            make: Some("SONY".into()),
            model: Some("ILCE-7M4".into()),
            lens: Some("FE 70-200mm F2.8 GM OSS II".into()),
            software: Some("Lightroom".into()),
        }
    }

    #[test]
    fn camera_info_little_endian() {
        assert_eq!(
            camera_info_from_tiff(&camera_tiff(false, "SONY", true)),
            all_four()
        );
    }

    #[test]
    fn camera_info_big_endian() {
        assert_eq!(
            camera_info_from_tiff(&camera_tiff(true, "SONY", true)),
            all_four()
        );
    }

    #[test]
    fn camera_info_without_exif_pointer_has_no_lens() {
        let c = camera_info_from_tiff(&camera_tiff(false, "SONY", false));
        assert_eq!(c.lens, None);
        assert_eq!(c.make.as_deref(), Some("SONY"));
        assert_eq!(c.model.as_deref(), Some("ILCE-7M4"));
    }

    #[test]
    fn short_ascii_is_read_inline() {
        // "A\0" is count 2, stored inline.
        let c = camera_info_from_tiff(&camera_tiff(false, "A", false));
        assert_eq!(c.make.as_deref(), Some("A"));
        let c = camera_info_from_tiff(&camera_tiff(true, "ABC", false));
        assert_eq!(c.make.as_deref(), Some("ABC"));
    }

    #[test]
    fn blank_values_are_none() {
        let c = camera_info_from_tiff(&camera_tiff(false, "   ", false));
        assert_eq!(c.make, None);
    }

    #[test]
    fn camera_info_garbage_is_default() {
        assert_eq!(
            camera_info_from_tiff(b"garbage bytes here"),
            CameraInfo::default()
        );
        assert_eq!(camera_info_from_tiff(&[]), CameraInfo::default());
        assert_eq!(
            camera_info_from_tiff(b"II*\0\xff\xff\xff\xff"),
            CameraInfo::default()
        );
    }

    #[test]
    fn every_truncation_is_safe() {
        let full = camera_tiff(false, "SONY", true);
        for n in 0..full.len() {
            let _ = camera_info_from_tiff(&full[..n]);
        }
        // Truncated before the string data: the strings are dropped, nothing panics.
        let c = camera_info_from_tiff(&full[..full.len() - 10]);
        assert_eq!(c.lens, None);
    }

    fn jpeg_with_exif(tiff: &[u8]) -> Vec<u8> {
        let mut seg = b"Exif\0\0".to_vec();
        seg.extend_from_slice(tiff);
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0]; // SOI + empty APP0
        j.extend_from_slice(&[0xFF, 0xE1]);
        j.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
        j.extend_from_slice(&seg);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    #[test]
    fn camera_info_from_a_jpeg_app1() {
        let j = jpeg_with_exif(&camera_tiff(false, "SONY", true));
        assert_eq!(camera_info_from_jpeg(&j), all_four());
    }

    #[test]
    fn xmp_app1_before_exif_is_skipped() {
        let tiff = camera_tiff(false, "SONY", true);
        let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        xmp.extend_from_slice(b"<x:xmpmeta/>");
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
        j.extend_from_slice(&((xmp.len() + 2) as u16).to_be_bytes());
        j.extend_from_slice(&xmp);
        let exif = jpeg_with_exif(&tiff);
        j.extend_from_slice(&exif[2..]); // drop the second SOI
        assert_eq!(camera_info_from_jpeg(&j), all_four());
    }

    #[test]
    fn length_less_markers_are_skipped() {
        let tiff = camera_tiff(false, "SONY", true);
        let mut j = vec![0xFF, 0xD8, 0xFF, 0x01, 0xFF, 0xD0, 0xFF, 0xD7];
        j.extend_from_slice(&jpeg_with_exif(&tiff)[2..]);
        assert_eq!(camera_info_from_jpeg(&j), all_four());
    }

    #[test]
    fn repeated_tag_keeps_the_first_readable_value() {
        // IFD0 with Make twice: "AAA" then "BBB".
        let mut t = b"II".to_vec();
        t.extend_from_slice(&42u16.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        for s in [b"AAA\0", b"BBB\0"] {
            t.extend_from_slice(&0x010Fu16.to_le_bytes());
            t.extend_from_slice(&2u16.to_le_bytes());
            t.extend_from_slice(&4u32.to_le_bytes());
            t.extend_from_slice(s);
        }
        t.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(camera_info_from_tiff(&t).make.as_deref(), Some("AAA"));
    }

    #[test]
    fn jpeg_without_exif_or_garbage_is_default() {
        assert_eq!(
            camera_info_from_jpeg(&[0xFF, 0xD8, 0xFF, 0xD9]),
            CameraInfo::default()
        );
        assert_eq!(camera_info_from_jpeg(b"nope"), CameraInfo::default());
        let j = jpeg_with_exif(&camera_tiff(false, "SONY", true));
        for n in 0..j.len() {
            let _ = camera_info_from_jpeg(&j[..n]);
        }
    }
}
