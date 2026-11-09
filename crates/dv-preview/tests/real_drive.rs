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
    for entry in std::fs::read_dir(dir).unwrap().flatten().take(3) {
        let bytes = dv_preview::arw::embedded_jpeg(&entry.path()).unwrap();
        assert!(
            bytes.len() > 20_000,
            "{} preview is {} bytes",
            entry.path().display(),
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
        .next()
        .unwrap()
        .path();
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
fn real_large_edited_jpg_thumbs_quickly() {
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
        .filter(|(len, _)| *len > 5_000_000)
        .min()
        .map(|(_, p)| p);
    let Some(jpg) = jpg else {
        eprintln!("skipping: no large jpg in {}", dir.display());
        return;
    };
    let started = std::time::Instant::now();
    let bytes = std::fs::read(&jpg).unwrap();
    eprintln!("read {} bytes in {:?}", bytes.len(), started.elapsed());
    let started = std::time::Instant::now();
    let t = dv_preview::thumb::make(&bytes, dv_preview::THUMB_LONG_EDGE).unwrap();
    eprintln!("decode only in {:?}", started.elapsed());
    let started = std::time::Instant::now();
    dv_preview::for_file(&jpg, dv_preview::Kind::Photo).unwrap();
    let took = started.elapsed();
    eprintln!("large JPG -> thumb in {took:?} ({}x{})", t.width, t.height);
    assert_eq!(t.width.max(t.height), 512);
    if !cfg!(debug_assertions) {
        assert!(took.as_millis() < 150, "took {took:?}");
    }
}
