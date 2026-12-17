//! Beträge und Flächen rechnet der Code in Hundertsteln (i64), die Datenbank liefert sie als
//! `(wert * 100)::bigint`.

/// 123456 → "1.234,56 €"
pub fn euro(cents: i64) -> String {
    format!("{}\u{a0}€", amount(cents))
}

/// Englisch: 123456 → "€1,234.56"
pub fn euro_en(cents: i64) -> String {
    format!("€{}", english(&amount(cents)))
}

/// Deutsche Zahl in englischer Schreibweise: "1.234,56" → "1,234.56"
pub fn english(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '.' => ',',
            ',' => '.',
            c => c,
        })
        .collect()
}

/// 123456 → "1.234,56"
pub fn amount(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let value = cents.unsigned_abs();
    let digits = (value / 100).to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push('.');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped},{:02}", value % 100)
}

/// 123456 → "1234,56", für Eingabefelder
pub fn amount_input(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let value = cents.unsigned_abs();
    format!("{sign}{},{:02}", value / 100, value % 100)
}

/// Liest "1.234,56", "1234,5", "1234.56" oder "1.234" (Tausenderpunkt) als Cent.
/// Leere Eingabe ergibt `None`.
pub fn parse_amount(input: &str, allow_negative: bool) -> Result<Option<i64>, String> {
    let error = || format!("„{}“ ist kein gültiger Betrag", input.trim());
    let mut text: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '€')
        .collect();
    if text.is_empty() {
        return Ok(None);
    }
    let negative = text.starts_with('-');
    if negative {
        if !allow_negative {
            return Err(format!("{} darf nicht negativ sein", input.trim()));
        }
        text.remove(0);
    }
    let (whole, fraction) = if text.contains(',') {
        let (whole, fraction) = text.split_once(',').ok_or_else(error)?;
        (whole.replace('.', ""), fraction.to_owned())
    } else {
        match text.split_once('.') {
            // Genau drei Stellen nach dem Punkt: Tausenderpunkt wie in "1.234"
            Some((whole, rest)) if rest.len() == 3 && !rest.contains('.') => {
                (format!("{whole}{rest}"), String::new())
            }
            Some((whole, fraction)) => (whole.to_owned(), fraction.to_owned()),
            None => (text.clone(), String::new()),
        }
    };
    let is_digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if whole.is_empty() || whole.len() > 12 || !is_digits(&whole) {
        return Err(error());
    }
    if fraction.len() > 2 || !is_digits(&fraction) {
        return Err(error());
    }
    let whole: i64 = whole.parse().map_err(|_| error())?;
    let fraction: i64 = format!("{fraction:0<2}").parse().map_err(|_| error())?;
    let cents = whole * 100 + fraction;
    Ok(Some(if negative { -cents } else { cents }))
}

/// Hundertstel ohne überflüssige Nullen: 7250 → "72,5", 300 → "3", 98_650 → "986,5"
pub fn decimal(hundredths: i64) -> String {
    let text = amount_input(hundredths);
    let text = text.trim_end_matches('0');
    text.trim_end_matches(',').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_amounts() {
        assert_eq!(amount(0), "0,00");
        assert_eq!(amount(-123456), "-1.234,56");
        assert_eq!(euro(100_000_000), "1.000.000,00\u{a0}€");
        assert_eq!(euro_en(-123456), "€-1,234.56");
        assert_eq!(decimal(7250), "72,5");
        assert_eq!(decimal(300), "3");
        assert_eq!(decimal(987), "9,87");
        assert_eq!(decimal(0), "0");
    }

    #[test]
    fn parses_amounts() {
        assert_eq!(parse_amount("72,5", false), Ok(Some(7250)));
        assert_eq!(parse_amount("1.234", false), Ok(Some(123400)));
        assert!(parse_amount("-1", false).is_err());
    }
}
