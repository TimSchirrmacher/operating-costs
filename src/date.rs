//! Kalenderdaten ohne Uhrzeit, genug für Fristen nach Monaten und Tagen.

use std::fmt;

const MONTHS_EN: [&str; 12] = [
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

const MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    pub fn new(year: i32, month: u32, day: u32) -> Option<Self> {
        let valid = (1900..=2200).contains(&year)
            && (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month);
        valid.then_some(Self { year, month, day })
    }

    /// "2026-12-16" oder "16.12.2026"
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let number = |text: &str, sizes: std::ops::RangeInclusive<usize>| -> Option<u32> {
            if sizes.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()) {
                text.parse().ok()
            } else {
                None
            }
        };
        let german = input.contains('.');
        let mut parts = input.split(if german { '.' } else { '-' });
        let (first, second, third) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let (year, month, day) = if german {
            (
                number(third, 4..=4)?,
                number(second, 1..=2)?,
                number(first, 1..=2)?,
            )
        } else {
            (
                number(first, 4..=4)?,
                number(second, 2..=2)?,
                number(third, 2..=2)?,
            )
        };
        Self::new(i32::try_from(year).ok()?, month, day)
    }

    /// Monatserster aus "2027-03", "2027-03-01", "03/2027" oder "03.2027"
    pub fn parse_month(input: &str) -> Option<Self> {
        let input = input.trim();
        if let Some((month, year)) = input.split_once(['/', '.']) {
            if month.len() > 2 || year.len() != 4 {
                return None;
            }
            return Self::new(year.parse().ok()?, month.parse().ok()?, 1);
        }
        let mut parts = input.split('-');
        let (year, month) = (parts.next()?, parts.next()?);
        match parts.next() {
            None | Some("01") if year.len() == 4 && month.len() == 2 => {}
            _ => return None,
        }
        Self::new(year.parse().ok()?, month.parse().ok()?, 1)
    }

    pub fn first_of_month(self) -> Self {
        Self { day: 1, ..self }
    }

    pub fn last_of_month(self) -> Self {
        Self {
            day: days_in_month(self.year, self.month),
            ..self
        }
    }

    /// Gleicher Tag n Monate später, am Monatsende gekürzt (31.01. + 1 = 28.02.)
    pub fn add_months(self, months: i32) -> Self {
        let index = self.year * 12 + self.month as i32 - 1 + months;
        let (year, month) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
        Self {
            year,
            month,
            day: self.day.min(days_in_month(year, month)),
        }
    }

    pub fn add_days(self, days: i64) -> Self {
        from_days(to_days(self) + days)
    }

    /// Tage von `self` bis `later`, negativ wenn `later` davor liegt
    pub fn days_until(self, later: Self) -> i64 {
        to_days(later) - to_days(self)
    }

    /// Ganze Monate von `self` bis `later`, angefangene zählen nicht
    pub fn months_until(self, later: Self) -> i32 {
        let months = (later.year - self.year) * 12 + later.month as i32 - self.month as i32;
        if later.day < self.day {
            months - 1
        } else {
            months
        }
    }

    /// "2026-12-16"
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// "2027-03", für Eingabefelder mit Monat
    pub fn iso_month(self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    /// "16. Dezember 2026"
    pub fn long(self) -> String {
        format!(
            "{}. {} {}",
            self.day,
            MONTHS[self.month as usize - 1],
            self.year
        )
    }

    /// "März 2027"
    pub fn month_name(self) -> String {
        format!("{} {}", MONTHS[self.month as usize - 1], self.year)
    }

    /// Englisch: "1 February 2027"
    pub fn long_en(self) -> String {
        format!(
            "{} {} {}",
            self.day,
            MONTHS_EN[self.month as usize - 1],
            self.year
        )
    }

    /// Englisch: "February 2027"
    pub fn month_name_en(self) -> String {
        format!("{} {}", MONTHS_EN[self.month as usize - 1], self.year)
    }

    /// "03/2027"
    pub fn short_month(self) -> String {
        format!("{:02}/{}", self.month, self.year)
    }
}

/// "16.12.2026"
impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}.{:02}.{}", self.day, self.month, self.year)
    }
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Tage seit 1970-01-01 (Algorithmus von Howard Hinnant)
fn to_days(date: Date) -> i64 {
    let year = i64::from(date.year) - i64::from(date.month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(date.month);
    let day_of_year =
        (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(date.day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn from_days(days: i64) -> Date {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (year_of_era + era * 400 + i64::from(month <= 2)) as i32;
    Date { year, month, day }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    #[test]
    fn parses_and_formats() {
        assert_eq!(d("2024-02-29").to_string(), "29.02.2024");
        assert!(Date::parse("2025-02-29").is_none());
        assert_eq!(d("29.2.2024"), d("2024-02-29"));
        assert!(Date::parse("29.02.24").is_none());
        assert!(Date::parse("2024-2-29").is_none());
        assert_eq!(Date::parse_month("03.2027"), Some(d("2027-03-01")));
        assert_eq!(Date::parse_month("2027-03"), Some(d("2027-03-01")));
        assert_eq!(Date::parse_month("3/2027"), Some(d("2027-03-01")));
        assert!(Date::parse_month("2027-03-02").is_none());
        assert_eq!(d("2026-12-16").long(), "16. Dezember 2026");
        assert_eq!(d("2027-03-01").month_name(), "März 2027");
    }

    #[test]
    fn calculates() {
        assert_eq!(d("2026-01-31").add_months(1), d("2026-02-28"));
        assert_eq!(d("2026-11-15").add_months(3), d("2027-02-15"));
        assert_eq!(d("2026-01-15").add_months(-36), d("2023-01-15"));
        assert_eq!(d("2026-12-30").add_days(3), d("2027-01-02"));
        assert_eq!(d("2024-02-28").add_days(1), d("2024-02-29"));
        assert_eq!(d("2027-02-10").last_of_month(), d("2027-02-28"));
        assert_eq!(d("2025-10-01").months_until(d("2026-10-01")), 12);
        assert_eq!(d("2025-10-15").months_until(d("2026-10-14")), 11);
        assert_eq!(d("2025-06-01").days_until(d("2026-05-31")), 364);
        assert_eq!(d("2024-03-01").days_until(d("2024-02-28")), -2);
    }
}
