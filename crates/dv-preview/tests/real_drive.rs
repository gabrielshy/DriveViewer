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
