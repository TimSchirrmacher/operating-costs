//! Filter für die Vorlagen (askama), gemeinsamer Code der Oberflächen

use std::fmt::Display;

/// Datum oder Monat für die Eingabefelder mit Kalender (`data-datum`, `data-monat`, siehe
/// static/datum.js): „2026-12-19“ → „19.12.2026“, „2026-12“ → „12/2026“. Anderes, etwa ein
/// schon deutsch eingegebenes Datum nach einem Fehler, bleibt, wie es ist.
pub fn de<T: Display>(value: T, _: &dyn askama::Values) -> askama::Result<String> {
    Ok(german(&value.to_string()))
}

pub fn german(text: &str) -> String {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    match bytes.len() {
        10 if bytes[4] == b'-'
            && bytes[7] == b'-'
            && digits(0..4)
            && digits(5..7)
            && digits(8..10) =>
        {
            format!("{}.{}.{}", &text[8..10], &text[5..7], &text[..4])
        }
        7 if bytes[4] == b'-' && digits(0..4) && digits(5..7) => {
            format!("{}/{}", &text[5..7], &text[..4])
        }
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::german;

    #[test]
    fn shows_dates_and_months_in_german() {
        assert_eq!(german("2026-12-19"), "19.12.2026");
        assert_eq!(german("2027-03"), "03/2027");
        assert_eq!(german("19.12.2026"), "19.12.2026");
        assert_eq!(german(""), "");
        assert_eq!(german("2026-1-19"), "2026-1-19");
    }
}
