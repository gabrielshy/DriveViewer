//! Runs only when the photographer's drive is attached. Skips silently otherwise.
use std::path::Path;

#[test]
fn real_arw_files_yield_a_large_jpeg_preview() {
    let dir = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\RAW");
    if !dir.is_dir() {
        eprintln!("skipping: {} not present", dir.display());
        return;
    }
    let mut checked = 0;
    let arws = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("arw")))
        .take(3);
    for path in arws {
        let bytes = dv_preview::arw::embedded_jpeg(&path).unwrap();
        assert!(
            bytes.len() > 20_000,
            "{} preview is {} bytes",
            path.display(),
            bytes.len()
        );
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        assert_eq!(
            &bytes[bytes.len() - 2..],
            &[0xFF, 0xD9],
            "preview ends with EOI"
        );
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn real_arw_and_jpg_become_512px_thumbnails() {
    let raw = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\RAW");
    let jpg_dir = Path::new("F:\\Client Work\\2026.10.24 Dance Night");
    if !raw.is_dir() {
        eprintln!("skipping: drive not present");
        return;
    }
    let arw = std::fs::read_dir(raw)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("arw")))
        .unwrap();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&arw, dv_preview::Kind::Raw).unwrap();
    eprintln!("ARW -> thumb in {:?}", started.elapsed());
    assert_eq!(t.width.max(t.height), 512);

    let jpg = std::fs::read_dir(jpg_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg")))
        .unwrap();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&jpg, dv_preview::Kind::Photo).unwrap();
    eprintln!("JPG -> thumb in {:?}", started.elapsed());
    assert_eq!(t.width.max(t.height), 512);
}

#[test]
fn real_largest_jpg_thumbs_within_the_per_megapixel_budget() {
    let dir = Path::new(r"F:/Client Work/2026.10.10 Marina Wedding");
    if !dir.is_dir() {
        eprintln!("skipping: drive not present");
        return;
    }
    let jpg = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg")))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.len(), p)))
        .max();
    let Some((len, jpg)) = jpg else {
        eprintln!("skipping: no jpg in {}", dir.display());
        return;
    };
    let mut dec =
        jpeg_decoder::Decoder::new(std::io::BufReader::new(std::fs::File::open(&jpg).unwrap()));
    dec.read_info().unwrap();
    let info = dec.info().unwrap();
    let mp = f64::from(info.width) * f64::from(info.height) / 1e6;
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&jpg, dv_preview::Kind::Photo).unwrap();
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let per_mp = ms / mp;
    eprintln!(
        "largest JPG {} bytes, {}x{} ({mp:.1} MP): {ms:.0} ms, {per_mp:.2} ms/MP",
        len, info.width, info.height
    );
    assert_eq!(t.width.max(t.height), 512);
    if !cfg!(debug_assertions) {
        assert!(per_mp <= 15.0, "{per_mp:.2} ms/MP");
    }
}

#[test]
fn real_portrait_arw_thumb_is_upright() {
    let arw = Path::new(r"F:\Client Work\2026.10.24 Dance Night\RAW\FR402121.ARW");
    if !arw.is_file() {
        eprintln!("skipping: {} not present", arw.display());
        return;
    }
    let p = dv_preview::arw::embedded_preview(arw).unwrap();
    eprintln!("FR402121.ARW IFD0 orientation {:?}", p.orientation);
    let t = dv_preview::for_file(arw, dv_preview::Kind::Raw).unwrap();
    assert!(
        t.height > t.width,
        "portrait frame should be taller than wide, got {}x{}",
        t.width,
        t.height
    );
}

#[test]
fn real_mp4_gets_a_thumbnail() {
    let dir = Path::new(r"F:\Client Work\2026.10.24 Dance Night\Video");
    if !dir.is_dir() {
        eprintln!("skipping: drive not present");
        return;
    }
    let mp4 = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")))
        .unwrap();
    let started = std::time::Instant::now();
    let t = dv_preview::for_file(&mp4, dv_preview::Kind::Video).unwrap();
    eprintln!(
        "MP4 -> thumb in {:?} ({}x{})",
        started.elapsed(),
        t.width,
        t.height
    );
    assert!(
        t.width.max(t.height) >= 256,
        "shell or ffmpeg produced a usable frame"
    );
    assert_eq!(&t.jpeg[..2], &[0xFF, 0xD8]);
    // A real frame: the JPEG decodes at the stated size and is not all letterbox black.
    let img = image::load_from_memory(&t.jpeg).unwrap().to_rgb8();
    assert_eq!((img.width(), img.height()), (t.width, t.height));
    assert!(
        img.pixels().any(|p| p.0.iter().any(|&c| c > 8)),
        "the frame is all black"
    );
}

#[test]
fn real_arw_and_jpg_carry_camera_info() {
    use dv_preview::{Kind, camera_info};
    let raw = Path::new(r"F:\Client Work\2026.10.24 Dance Night\RAW\FR405485.ARW");
    let jpg = Path::new(r"F:\Client Work\2026.10.24 Dance Night\2026.10.24 Dance Night-1.jpg");
    if !raw.is_file() || !jpg.is_file() {
        eprintln!("skipping: drive files not present");
        return;
    }
    let c = camera_info(raw, Kind::Raw).unwrap();
    eprintln!("{c:?}");
    assert_eq!(c.model.as_deref(), Some("ILCE-7M4"));
    // This frame was shot on the Sigma 24-70; the 70-200 is on another frame of the shoot.
    assert_eq!(c.lens.as_deref(), Some("24-70mm F2.8 DG DN II | Art 024"));
    let tele = Path::new("F:\\Client Work\\2026.10.24 Dance Night\\RAW\\FR402121.ARW");
    if tele.is_file() {
        let t = camera_info(tele, Kind::Raw).unwrap();
        assert_eq!(t.lens.as_deref(), Some("FE 70-200mm F2.8 GM OSS II"));
    } else {
        eprintln!("skipping: {} not present", tele.display());
    }
    let j = camera_info(jpg, Kind::Photo).unwrap();
    eprintln!("{j:?}");
    assert!(
        j.software
            .as_deref()
            .is_some_and(|s| s.starts_with("Adobe Photoshop Lightroom")),
        "{j:?}"
    );
    assert_eq!(
        camera_info(raw, Kind::Video).unwrap(),
        dv_preview::CameraInfo::default()
    );
}
