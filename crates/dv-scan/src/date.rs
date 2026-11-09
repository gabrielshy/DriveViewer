#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

/// A leading `YYYY.MM.DD` or `YYYY-MM-DD` (single-digit month and day allowed).
pub fn date_in_name(name: &str) -> Option<Date> {
    let head: String = name
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    let parts: Vec<&str> = head.split(['.', '-']).filter(|p| !p.is_empty()).collect();
    if parts.len() < 3 || parts[0].len() != 4 {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month: u32 = parts[1].parse().ok()?;
    let day: u32 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(Date { year, month, day })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_prefix() {
        assert_eq!(
            date_in_name("2026.10.24 Dance Night"),
            Some(Date {
                year: 2026,
                month: 10,
                day: 24
            })
        );
    }

    #[test]
    fn single_digit_day() {
        assert_eq!(
            date_in_name("2026.8.9 Charlotte, NC"),
            Some(Date {
                year: 2026,
                month: 8,
                day: 9
            })
        );
    }

    #[test]
    fn dashed_prefix() {
        assert_eq!(
            date_in_name("2026-08-14"),
            Some(Date {
                year: 2026,
                month: 8,
                day: 14
            })
        );
    }

    #[test]
    fn no_date() {
        assert_eq!(date_in_name("MetroPowerlifting"), None);
        assert_eq!(date_in_name("Gym Edit Footage"), None);
        assert_eq!(date_in_name("2026"), None);
    }

    #[test]
    fn rejects_impossible_dates() {
        assert_eq!(date_in_name("2026.13.01 x"), None);
        assert_eq!(date_in_name("2026.02.40 x"), None);
    }

    #[test]
    fn dates_order_chronologically() {
        let a = Date {
            year: 2026,
            month: 8,
            day: 9,
        };
        let b = Date {
            year: 2026,
            month: 10,
            day: 24,
        };
        assert!(a < b);
    }
}
