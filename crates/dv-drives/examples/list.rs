fn main() {
    for d in dv_drives::list() {
        println!(
            "{}: {:>10} {:<24} serial {:08X} {:>8.2} GB used of {:>8.2} GB{}",
            d.letter,
            d.filesystem,
            d.label,
            d.serial,
            d.used_bytes() as f64 / 1e9,
            d.total_bytes as f64 / 1e9,
            if d.removable { " (removable)" } else { "" }
        );
    }
    println!("system: {:?}", dv_drives::system_letter());
}
