use dv_scan::Date;

/// "97 B", "621 MB", "9.6 GB", "16 GB", "190 GB", "1.27 TB". Decimal units, as drive makers use.
pub fn bytes(n: u64) -> String {
    let b = n as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e10 {
        format!("{:.0} GB", b / 1e9)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{n} B")
    }
}

/// "3,364"
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Oct 24, 2026"
pub fn date_label(d: Date) -> String {
    let m = MONTHS[(d.month.clamp(1, 12) - 1) as usize];
    format!("{m} {}, {}", d.day, d.year)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_pick_a_unit_and_sensible_precision() {
        assert_eq!(bytes(97), "97 B");
        assert_eq!(bytes(621_000_000), "621 MB");
        assert_eq!(bytes(1_491_000_000), "1.5 GB");
        assert_eq!(bytes(9_644_000_000), "9.6 GB");
        assert_eq!(bytes(16_448_000_000), "16 GB");
        assert_eq!(bytes(190_028_000_000), "190 GB");
        assert_eq!(bytes(1_268_000_000_000), "1.27 TB");
        assert_eq!(bytes(3_700_000_000_000), "3.70 TB");
    }

    #[test]
    fn counts_get_thousands_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(382), "382");
        assert_eq!(count(3364), "3,364");
        assert_eq!(count(25_650), "25,650");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn dates_read_like_a_caption() {
        assert_eq!(
            date_label(Date {
                year: 2026,
                month: 10,
                day: 24
            }),
            "Oct 24, 2026"
        );
        assert_eq!(
            date_label(Date {
                year: 2026,
                month: 1,
                day: 1
            }),
            "Jan 1, 2026"
        );
    }
}
