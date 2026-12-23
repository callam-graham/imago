//! As much of a calendar as Imago needs (proleptic Gregorian, UTC).

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
/// 1970 began on a Thursday.
const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Civil {
    /// None if there is no such moment, which cameras do write (`0000:00:00`).
    pub fn new(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<Self> {
        let valid = (1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days_in(year, month)).contains(&day)
            && hour < 24
            && minute < 60
            && second <= 60;
        valid.then_some(Self { year, month, day, hour, minute, second: second.min(59) })
    }

    // Both conversions are Howard Hinnant's, http://howardhinnant.github.io/date_algorithms.html
    pub fn from_ms(ms: i64) -> Self {
        let days = ms.div_euclid(DAY_MS);
        let s = u32::try_from(ms.rem_euclid(DAY_MS) / 1000).unwrap_or(0);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
        let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
        let year = yoe + era * 400 + i64::from(month <= 2);
        Self { year, month, day, hour: s / 3600, minute: s / 60 % 60, second: s % 60 }
    }

    pub fn to_ms(self) -> i64 {
        let y = if self.month <= 2 { self.year - 1 } else { self.year };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(self.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        let seconds = i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second);
        days * DAY_MS + seconds * 1000
    }
}

/// `2026-12`
pub fn month(ms: i64) -> String {
    let c = Civil::from_ms(ms);
    format!("{:04}-{:02}", c.year, c.month)
}

/// `December 2026`, for a bucket's `2026-12`.
pub fn month_title(month: &str) -> String {
    let name = |m: &str| MONTHS.get(m.parse::<usize>().ok()?.checked_sub(1)?).copied();
    match month.split_once('-').and_then(|(y, m)| Some((y, name(m)?))) {
        Some((year, name)) => format!("{name} {year}"),
        None => month.to_owned(),
    }
}

/// `Wednesday, 23 December 2026`
pub fn day_title(ms: i64) -> String {
    let c = Civil::from_ms(ms);
    let weekday = DAYS[usize::try_from(ms.div_euclid(DAY_MS).rem_euclid(7)).unwrap_or(0)];
    format!("{weekday}, {} {} {}", c.day, MONTHS[c.month as usize - 1], c.year)
}

/// `14:05`
pub fn clock(ms: i64) -> String {
    let c = Civil::from_ms(ms);
    format!("{:02}:{:02}", c.hour, c.minute)
}

/// An RFC 3339 time as an instant, and as the clock there said it.
/// Without an offset it is taken for UTC.
pub fn parse_rfc3339(text: &str) -> Option<(i64, i64)> {
    let text = text.trim();
    let (date, rest) = (text.get(..10)?, text.get(11..)?);
    let n = |s: Option<&str>| s?.parse::<u32>().ok();
    let civil = Civil::new(
        date.get(..4)?.parse().ok()?,
        n(date.get(5..7))?,
        n(date.get(8..10))?,
        n(rest.get(..2))?,
        n(rest.get(3..5))?,
        n(rest.get(6..8))?,
    )?;
    let tail = rest.get(8..)?;
    let digits = tail.strip_prefix('.').unwrap_or("");
    let fraction: String = digits.chars().take_while(char::is_ascii_digit).take(3).collect();
    let ms: i64 = format!("{fraction:0<3}").parse().unwrap_or(0);
    let local = civil.to_ms() + ms;
    let offset = tail.find(['+', '-']).and_then(|at| parse_offset(&tail[at..])).unwrap_or(0);
    Some((local - offset, local))
}

/// `+05:30` or `-0800`, in milliseconds.
pub fn parse_offset(text: &str) -> Option<i64> {
    let text = text.trim();
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits: String = text[1..].chars().filter(|c| *c != ':').collect();
    let (h, m) = (digits.get(..2)?.parse::<i64>().ok()?, digits.get(2..4)?.parse::<i64>().ok()?);
    (h <= 15 && m < 60).then_some(sign * (h * 60 + m) * 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        assert_eq!(Civil::from_ms(0), Civil::new(1970, 1, 1, 0, 0, 0).unwrap());
        for days in (-200_000..200_000).step_by(13) {
            let ms = days * DAY_MS + 45_296_000;
            let c = Civil::from_ms(ms);
            assert_eq!((c.to_ms(), c.hour, c.minute, c.second), (ms, 12, 34, 56));
        }
        assert_eq!(Civil::from_ms(-1000).year, 1969);
    }

    #[test]
    fn impossible_dates() {
        assert_eq!(Civil::new(0, 0, 0, 0, 0, 0), None);
        assert_eq!(Civil::new(2025, 2, 29, 0, 0, 0), None);
        assert!(Civil::new(2024, 2, 29, 0, 0, 0).is_some());
        assert_eq!(Civil::new(1900, 2, 29, 0, 0, 0), None);
    }

    #[test]
    fn titles() {
        let ms = Civil::new(2026, 12, 23, 14, 5, 0).unwrap().to_ms();
        assert_eq!(month(ms), "2026-12");
        assert_eq!(month_title("2026-12"), "December 2026");
        assert_eq!(day_title(ms), "Wednesday, 23 December 2026");
        assert_eq!(clock(ms), "14:05");
    }

    #[test]
    fn rfc3339() {
        let utc = Civil::new(2024, 7, 1, 10, 0, 0).unwrap().to_ms();
        assert_eq!(parse_rfc3339("2024-07-01T10:00:00Z"), Some((utc, utc)));
        assert_eq!(parse_rfc3339("2024-07-01T12:00:00.250+02:00"), Some((utc + 250, utc + 7_200_250)));
        assert_eq!(parse_rfc3339("2024-07-01T02:00:00-0800"), Some((utc, utc - 28_800_000)));
        assert_eq!(parse_rfc3339("nonsense, but long enough"), None);
        assert_eq!(parse_rfc3339("é024-07-01T10:00:00Z"), None);
        assert_eq!(parse_offset("+5:3é"), None);
    }
}
