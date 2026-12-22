//! Bescheide verstehen: aus den gelesenen Zeilen (src/scan.rs) die Komponenten mit Betrag,
//! den Gesamtbetrag, den Zeitraum und den Titel. Für Bescheide über Grundbesitzabgaben und
//! ähnliche Sammelrechnungen mit einer Zeile je Komponente und dem Jahresbetrag in der
//! letzten Spalte.
//!
//! Die Texterkennung kennt keine Umlaute, kein ß und kein €; Kommas liest sie oft als Punkt
//! oder lässt sie weg ("362.15E", "36215E", "386 40 E"). Komponenten werden daher unscharf an
//! Stichwörtern erkannt, ein "?" steht für ein unbekanntes Zeichen.

use crate::date::Date;

/// Art einer Komponente mit dem Namen und der Betriebskostenart einer neuen Unterposition
#[derive(Debug, PartialEq, Eq)]
pub struct Topic {
    pub name: &'static str,
    /// Nach § 2 BetrKV
    pub cost_type: i16,
    keywords: &'static [&'static str],
}

/// In dieser Reihenfolge geprüft: Schmutzwasser vor Wasser
pub static TOPICS: &[Topic] = &[
    Topic {
        name: "Grundsteuer",
        cost_type: 1,
        keywords: &["grundsteuer"],
    },
    Topic {
        name: "Schmutzwasser",
        cost_type: 3,
        keywords: &[
            "schmutzwasser",
            "abwasser",
            "kanalbenutzung",
            "entwasserung",
        ],
    },
    Topic {
        name: "Niederschlagswasser",
        cost_type: 3,
        keywords: &["niederschlag", "regenwasser", "oberflachenwasser"],
    },
    Topic {
        name: "Abfallgebühren",
        cost_type: 8,
        keywords: &["abfall", "mull", "behalter", "biotonne", "tonne"],
    },
    Topic {
        name: "Straßenreinigung",
        cost_type: 8,
        keywords: &["strassenreinig", "winterdienst"],
    },
    Topic {
        name: "Wasser",
        cost_type: 2,
        keywords: &[
            "frischwasser",
            "trinkwasser",
            "wasserversorgung",
            "wassergeld",
            "wasserverbrauch",
        ],
    },
];

/// Kleinbuchstaben ohne Umlaute, nur Buchstaben, Ziffern und "?"
pub fn normalize(text: &str) -> Vec<char> {
    let mut chars = Vec::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' => chars.push('a'),
            'ö' => chars.push('o'),
            'ü' => chars.push('u'),
            'ß' => chars.extend(['s', 's']),
            c if c.is_ascii_alphanumeric() || c == '?' => chars.push(c),
            _ => {}
        }
    }
    chars
}

/// Fehler, mit denen `keyword` bestenfalls in `text` vorkommt, wenn es höchstens so viele
/// sind, wie seine Länge zulässt. "?" im Text passt auf jedes Zeichen.
fn fuzzy_errors(text: &[char], keyword: &str) -> Option<usize> {
    let pattern: Vec<char> = keyword.chars().collect();
    let tolerance = match pattern.len() {
        0..=4 => 0,
        5..=8 => 1,
        _ => 2,
    };
    // Spalte j: kleinste Zahl von Fehlern, mit der das Muster bis i an Stelle j endet
    let mut previous: Vec<usize> = vec![0; text.len() + 1];
    for (i, p) in pattern.iter().enumerate() {
        let mut current = vec![i + 1; text.len() + 1];
        for (j, t) in text.iter().enumerate() {
            let substitute = previous[j] + usize::from(t != p && *t != '?');
            current[j + 1] = substitute.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        previous = current;
    }
    previous
        .into_iter()
        .min()
        .filter(|errors| *errors <= tolerance)
}

fn contains_fuzzy(text: &[char], keyword: &str) -> bool {
    fuzzy_errors(text, keyword).is_some()
}

/// Die Art, deren Stichwort am besten passt; bei gleich guten das längere Stichwort
pub fn topic_of(text: &str) -> Option<&'static Topic> {
    best_topic(text).map(|(_, topic)| topic)
}

/// Lesefehler im Stichwort der Bezeichnung, `None` ohne Stichwort
pub fn errors(text: &str) -> Option<usize> {
    best_topic(text).map(|(errors, _)| errors)
}

/// Betrag am Ende einer Zeile
pub fn last_amount(row: &str) -> Option<i64> {
    trailing_amount(&tokens(row)).map(|(amount, _)| amount)
}

fn best_topic(text: &str) -> Option<(usize, &'static Topic)> {
    let text = normalize(text);
    TOPICS
        .iter()
        .filter_map(|topic| {
            topic
                .keywords
                .iter()
                .filter_map(|keyword| {
                    let errors = fuzzy_errors(&text, keyword)?;
                    Some((errors, std::cmp::Reverse(keyword.len())))
                })
                .min()
                .map(|rank| (rank, topic))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|((errors, _), topic)| (errors, topic))
}

/// Wörter, in denen die Texterkennung den Umlaut oder das ß nicht kennt
const REPAIRS: &[(&str, &str)] = &[
    ("?ber", "über"),
    ("f?r", "für"),
    // auch ohne den Buchstaben davor: "Schmutzwassereb?hr", "Beh?lte"
    ("b?hr", "bühr"),
    ("h?lte", "hälte"),
    ("stra?e", "straße"),
    ("m?ll", "müll"),
    ("f?llig", "fällig"),
    ("eigent?m", "eigentüm"),
    ("gem??", "gemäß"),
    ("zust?ndig", "zuständig"),
    ("gr??e", "größe"),
    ("grundst?ck", "grundstück"),
    ("gl?ubiger", "gläubiger"),
    ("j?hrlich", "jährlich"),
];

/// Setzt Umlaute und ß in bekannte Wörter ein: "Beh?lter" → "Behälter"
pub fn repair(text: &str) -> String {
    let mut text = text.to_owned();
    for (pattern, replacement) in REPAIRS {
        let mut start = 0;
        while let Some(found) = text[start..]
            .to_lowercase()
            .find(pattern)
            .map(|index| index + start)
        {
            let original = &text[found..found + pattern.len()];
            let upper = original.chars().next().is_some_and(char::is_uppercase);
            let mut fixed = (*replacement).to_owned();
            if upper {
                fixed = fixed
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().chain(fixed.chars().skip(1)).collect())
                    .unwrap_or(fixed);
            }
            text.replace_range(found..found + pattern.len(), &fixed);
            start = found + fixed.len();
        }
    }
    text
}

fn is_currency(token: &str) -> bool {
    matches!(
        token,
        "€" | "E" | "e" | "C" | "c" | "EUR" | "Eur" | "Euro" | "EURO"
    )
}

fn is_noise(token: &str) -> bool {
    token.chars().all(|c| !c.is_alphanumeric())
}

/// Betrag aus einem Wort am Ende einer Zeile. Ohne Komma oder Punkt nur mit Währung: die
/// Texterkennung lässt das Komma manchmal weg ("36215E" sind 362,15 €), eine Menge wie "215"
/// soll aber nicht als Betrag gelten.
fn amount_token(token: &str, currency_after: bool) -> Option<i64> {
    let start = token.find(|c: char| c.is_ascii_digit())?;
    let mut text = &token[start..];
    let mut currency = currency_after;
    loop {
        let trimmed = text.trim_end_matches(['€', 'E', 'e', 'C', 'c']);
        if trimmed.len() != text.len() {
            currency = true;
        }
        let trimmed = trimmed.trim_end_matches(['.', ',', ')', '|', ':', ';', '\'']);
        if trimmed.len() == text.len() {
            break;
        }
        text = trimmed;
    }
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c.is_ascii_digit() || ".,'".contains(c))
    {
        return None;
    }
    let digits = |part: &str| -> Option<i64> {
        let digits: String = part.chars().filter(char::is_ascii_digit).collect();
        if digits.is_empty() || digits.len() > 9 {
            return None;
        }
        digits.parse().ok()
    };
    match text.rfind(['.', ',', '\'']) {
        Some(index) => {
            let (whole, fraction) = (&text[..index], &text[index + 1..]);
            match fraction.len() {
                2 => Some(digits(whole).unwrap_or(0) * 100 + digits(fraction)?),
                3 if currency => Some(digits(text)? * 100),
                _ => None,
            }
        }
        None if currency && text.len() >= 3 => digits(text),
        None => None,
    }
}

/// Betrag in der letzten Spalte einer Zeile, `None`, wenn die Zeile nicht auf einen Betrag
/// endet
fn trailing_amount(tokens: &[&str]) -> Option<(i64, usize)> {
    let mut end = tokens.len();
    let mut currency = false;
    while end > 0 {
        let token = tokens[end - 1];
        if is_currency(token) {
            currency = true;
            end -= 1;
            continue;
        }
        if is_noise(token) {
            end -= 1;
            continue;
        }
        // "386 40 E": Komma als Lücke gelesen
        if currency && end >= 2 && token.len() == 2 && token.chars().all(|c| c.is_ascii_digit()) {
            let previous = tokens[end - 2];
            let euros = previous.trim_start_matches(|c: char| !c.is_ascii_digit());
            if !euros.is_empty()
                && euros.len() <= 5
                && euros.chars().all(|c| c.is_ascii_digit() || c == '.')
                && let Some(euros) = amount_token(&format!("{euros},00"), false)
            {
                return Some((euros + token.parse::<i64>().ok()?, end - 2));
            }
        }
        return amount_token(token, currency).map(|amount| (amount, end - 1));
    }
    None
}

/// Wörter einer Zeile. Zusammengeklebte Spalten trennt das Euro-Zeichen zwischen Ziffern:
/// "0.00E237.20E" sind "0.00E" und "237.20E".
fn tokens(row: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    for word in row.split_whitespace() {
        let mut start = 0;
        let chars: Vec<(usize, char)> = word.char_indices().collect();
        for window in chars.windows(3) {
            let [(_, before), (at, currency), (_, after)] = window else {
                continue;
            };
            if matches!(currency, 'E' | '€')
                && (before.is_ascii_digit() || *before == '.')
                && after.is_ascii_digit()
            {
                let end = at + currency.len_utf8();
                tokens.push(&word[start..end]);
                start = end;
            }
        }
        tokens.push(&word[start..]);
    }
    tokens
}

/// Beträge in den Spalten einer Zeile, Nullen ("000", "00 E") eingeschlossen
fn money_columns(tokens: &[&str]) -> Vec<i64> {
    let mut columns = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if is_currency(token) || is_noise(token) {
            continue;
        }
        let bare = token.trim_end_matches(['€', 'E', 'e', 'C', 'c', '.', ',']);
        if !bare.is_empty() && bare.chars().all(|c| c == '0') {
            columns.push(0);
            continue;
        }
        let currency_after = tokens.get(index + 1).is_some_and(|next| is_currency(next));
        // "386 40 E": Komma als Lücke gelesen
        if currency_after
            && index > 0
            && token.len() == 2
            && token.chars().all(|c| c.is_ascii_digit())
            && let Ok(euros) = tokens[index - 1].parse::<i64>()
            && tokens[index - 1].len() <= 5
        {
            columns.push(euros * 100 + token.parse::<i64>().unwrap_or(0));
            continue;
        }
        if let Some(amount) = amount_token(token, currency_after) {
            columns.push(amount);
        }
    }
    columns
}

/// Betrag einer Zeile. Bescheide haben oft die Spalten neu, alt und Änderung; ist alt 0,
/// sind neu und Änderung gleich. Verliert die Erkennung in der letzten Spalte Ziffern ("215E"
/// nach "362.15E 000E") oder liest sie das Euro-Zeichen als Ziffer ("248306" nach
/// "248.30 E 00 E"), gilt die Spalte neu.
fn row_amount(tokens: &[&str]) -> Option<(i64, usize)> {
    let last = trailing_amount(tokens);
    let (digits, end) = match last {
        Some((amount, at)) => (amount.to_string(), at),
        None => {
            let at = tokens
                .iter()
                .rposition(|token| !is_currency(token) && !is_noise(token))?;
            let token = tokens[at];
            if token.len() < 3 || !token.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            (token.to_owned(), at)
        }
    };
    let columns = money_columns(&tokens[..end]);
    if let [.., new, 0] = columns[..]
        && new > 0
    {
        let new_digits = new.to_string();
        let lost = new_digits.len() > digits.len() && new_digits.ends_with(&digits);
        let extra = digits.len() == new_digits.len() + 1 && digits.starts_with(&new_digits);
        if lost || extra {
            return Some((new, end));
        }
    }
    match last {
        Some(found) => Some(found),
        // "38640" nach "386.40E 0.00E": die letzte Spalte ohne Komma und Währung
        None if columns.len() >= 2 && columns.last() == Some(&0) => {
            digits.parse().ok().map(|amount| (amount, end))
        }
        None => None,
    }
}

fn letters(token: &str) -> usize {
    token
        .chars()
        .filter(|c| c.is_alphabetic() || *c == '?')
        .count()
}

/// Bezeichnung einer Zeile: ihre Wörter vor dem Betrag mit mindestens zwei Buchstaben
fn label(tokens: &[&str]) -> String {
    let words: Vec<String> = tokens
        .iter()
        .filter(|token| letters(token) >= 2)
        .map(|token| {
            // "Gesamt1.204,56" → "Gesamt"
            let word = if token.starts_with(|c: char| c.is_alphabetic()) {
                token
                    .split(|c: char| c.is_ascii_digit())
                    .next()
                    .unwrap_or(token)
            } else {
                token
            };
            word.trim_matches(|c: char| !c.is_alphanumeric() && c != '?' && c != ')' && c != '(')
                .to_owned()
        })
        .filter(|word| letters(word) >= 2)
        .collect();
    repair(&words.join(" "))
}

/// Überschriften wie "Festsetzungen Grundsteuer B" ohne das Wort davor
fn heading_label(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| {
            let word = normalize(word).into_iter().collect::<String>();
            !word.starts_with("festsetzung")
                && !word.starts_with("bescheid")
                && word != "uber"
                && word != "?ber"
                && !word.chars().all(|c| c.is_ascii_digit())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "01.08.-31.12." und Lesarten wie "0108-311215426E" oder "01.08-31 12": (Tag, Monat) bis
/// (Tag, Monat)
fn day_range(row: &str) -> Option<((u32, u32), (u32, u32))> {
    let chars: Vec<char> = row.chars().collect();
    for (index, c) in chars.iter().enumerate() {
        if *c != '-' {
            continue;
        }
        let left: String = chars[..index]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_digit() || **c == '.')
            .filter(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let right: String = chars[index + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit() || **c == '.' || **c == ' ')
            .filter(|c| c.is_ascii_digit())
            .take(4)
            .collect();
        if left.len() < 4 || right.len() < 4 {
            continue;
        }
        let left = &left[left.len() - 4..];
        let number = |text: &str| text.parse::<u32>().ok();
        let (d1, m1, d2, m2) = (
            number(&left[..2])?,
            number(&left[2..])?,
            number(&right[..2])?,
            number(&right[2..])?,
        );
        if (1..=31).contains(&d1)
            && (1..=12).contains(&m1)
            && (1..=31).contains(&d2)
            && (1..=12).contains(&m2)
        {
            return Some(((d1, m1), (d2, m2)));
        }
    }
    None
}

/// Jahreszahlen 1990 bis 2099 in einer Zeile
fn years(row: &str) -> Vec<i32> {
    row.split(|c: char| !c.is_ascii_digit())
        .filter(|part| part.len() == 4)
        .filter_map(|part| part.parse().ok())
        .filter(|year| (1990..2100).contains(year))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Component {
    pub label: String,
    /// Cent
    pub amount: i64,
    pub topic: Option<&'static Topic>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub title: String,
    pub components: Vec<Component>,
    /// Gesamtbetrag laut Bescheid
    pub total: Option<i64>,
    pub from: Option<Date>,
    pub to: Option<Date>,
}

impl Reading {
    pub fn sum(&self) -> i64 {
        self.components.iter().map(|c| c.amount).sum()
    }
}

/// Wie schlecht gelesene Zeilen aufgehen: 0, wenn die Komponenten den Gesamtbetrag ergeben,
/// sonst die Abweichung in Cent, ohne Komponenten oder Gesamtbetrag noch mehr
pub fn badness(rows: &[String]) -> u64 {
    let reading = read(rows);
    match reading.total {
        _ if reading.components.is_empty() => u64::MAX,
        Some(total) => total.abs_diff(reading.sum()),
        None => u64::MAX / 2 - reading.components.len() as u64,
    }
}

/// Wie viele Zeilen nach einer Überschrift ihre Datenzeile stehen darf
const HEADING_REACH: usize = 4;
/// Längste Überschrift in Wörtern
const HEADING_WORDS: usize = 5;

pub fn read(rows: &[String]) -> Reading {
    let mut reading = Reading::default();
    // Komponenten mit der Zeile, aus der sie stammen
    let mut found: Vec<(Component, &str)> = Vec::new();
    let mut heading: Option<(String, &'static Topic, usize)> = None;
    let mut total_before: Option<i64> = None;
    for (index, row) in rows.iter().enumerate() {
        let tokens = tokens(row);
        if reading.title.is_empty() && contains_fuzzy(&normalize(row), "bescheid") {
            reading.title = repair(&heading_or_title(row));
        }
        let Some((amount, at)) = row_amount(&tokens) else {
            // Überschriften sind kurz, Spaltenköpfe wie "Jahr Zeitraum … Jahressteuer" nicht
            if tokens.len() <= HEADING_WORDS
                && let Some(topic) = topic_of(row)
            {
                heading = Some((repair(&heading_label(row)), topic, index));
            }
            continue;
        };
        // Wörter vor dem Betrag, auch die vor seinen Ziffern: "Gesamt1.204,56"
        let mut words: Vec<&str> = tokens[..at].to_vec();
        let prefix = tokens[at]
            .find(|c: char| c.is_ascii_digit())
            .map_or("", |digit| &tokens[at][..digit]);
        if !prefix.is_empty() {
            words.push(prefix);
        }
        let text = label(&words);
        let normalized = normalize(&text);
        let is_total = contains_fuzzy(&normalized, "gesamt")
            || normalized.starts_with(&['s', 'u', 'm', 'm', 'e'])
            || contains_fuzzy(&normalized, "zuzahlen");
        if is_total {
            if found.is_empty() {
                total_before.get_or_insert(amount);
                continue;
            }
            reading.total = Some(amount);
            break;
        }
        if amount == 0 {
            continue;
        }
        let topic = topic_of(&text);
        let component = match (topic, &heading) {
            (Some(topic), _) => Component {
                label: text,
                amount,
                topic: Some(topic),
            },
            (None, Some((heading_text, topic, since)))
                if letters(&text) < 3 && index - since <= HEADING_REACH =>
            {
                Component {
                    label: heading_text.clone(),
                    amount,
                    topic: Some(topic),
                }
            }
            // Unbekannte Zeilen nur zwischen erkannten Komponenten und Gesamtbetrag
            (None, _) if !found.is_empty() && letters(&text) >= 3 => Component {
                label: text,
                amount,
                topic: None,
            },
            _ => continue,
        };
        heading = None;
        found.push((component, row.as_str()));
    }
    // Gesamtbetrag nur vorne: so viele Komponenten, wie er ergibt
    if reading.total.is_none()
        && let Some(total) = total_before
    {
        reading.total = Some(total);
        let mut sum = 0;
        if let Some(count) = found.iter().position(|(component, _)| {
            sum += component.amount;
            sum == total
        }) {
            found.truncate(count + 1);
        }
    }
    // Zeitraum aus den Zeilen der Komponenten, das Jahr aus ihnen oder aus dem Titel
    let mut all_years: Vec<i32> = found.iter().flat_map(|(_, row)| years(row)).collect();
    if all_years.is_empty() {
        all_years = years(&reading.title);
    }
    all_years.sort_unstable();
    let year = all_years
        .chunk_by(|a, b| a == b)
        .max_by_key(|run| run.len())
        .and_then(|run| run.first().copied());
    if let Some(year) = year {
        let ranges: Vec<_> = found.iter().filter_map(|(_, row)| day_range(row)).collect();
        let from = ranges
            .iter()
            .filter_map(|((day, month), _)| Date::new(year, *month, *day))
            .min()
            .or_else(|| Date::new(year, 1, 1));
        let to = ranges
            .iter()
            .filter_map(|(_, (day, month))| Date::new(year, *month, *day))
            .max()
            .or_else(|| Date::new(year, 12, 31));
        if let (Some(from), Some(to)) = (from, to)
            && from <= to
        {
            reading.from = Some(from);
            reading.to = Some(to);
        }
    }
    reading.components = found.into_iter().map(|(component, _)| component).collect();
    reading
}

fn heading_or_title(row: &str) -> String {
    let title: String = row.split("  ").next().unwrap_or(row).trim().to_owned();
    title.chars().take(120).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn reads_amounts_as_the_ocr_writes_them() {
        let amount = |row: &str| row_amount(&tokens(row)).map(|(amount, _)| amount);
        assert_eq!(amount("Grundsteuer 362,15 €"), Some(36_215));
        assert_eq!(amount("x 0.00E 36215E"), Some(36_215));
        assert_eq!(amount("x 386 40 E 0.00E 38640 E"), Some(38_640));
        assert_eq!(amount("x 237 20 E"), Some(23_720));
        assert_eq!(amount("x 21 18 E1 000E 21.18"), Some(2_118));
        assert_eq!(amount("Gesamt1.204.56 E"), Some(120_456));
        assert_eq!(amount("Summe 1.234,56"), Some(123_456));
        assert_eq!(amount("x 000.E"), Some(0));
        assert_eq!(amount("Abfall 198.95c"), Some(19_895));
        // Spalten neu, alt, Änderung: die letzte verlesen
        assert_eq!(
            amount("2024 01.08-3112. 15426E 000 650.00 36215E 000E 215E"),
            Some(36_215)
        );
        assert_eq!(
            amount("Behälter 0 41.32 248.30 E 00 E 248306"),
            Some(24_830)
        );
        assert_eq!(amount("Grundsteuer 650.00E 600.00E 50.00E"), Some(5_000));
        // zusammengeklebte Spalten, letzte ohne Komma
        assert_eq!(amount("Abfall 0 41.32 248.30 E0.00E248.30E"), Some(24_830));
        assert_eq!(
            amount("Schmutzwasser 26 386 40 E 0.00E 38640"),
            Some(38_640)
        );
        assert_eq!(amount("Schmutzwasser 26 0.00E 2693"), None);
        // Mengen, Telefonnummern und IBAN sind keine Beträge
        assert_eq!(amount("Zimmer 226"), None);
        assert_eq!(amount("Telefon 02406/83-228"), None);
        assert_eq!(amount("IBAN: DE00 1234 5678 9012 3456 78"), None);
        assert_eq!(amount("Datum: 31. Juli 2024"), None);
    }

    #[test]
    fn matches_keywords_despite_ocr_errors() {
        let name = |text: &str| topic_of(text).map(|t| t.name);
        assert_eq!(name("Festsetzungen Grundsteuer B"), Some("Grundsteuer"));
        assert_eq!(name("Schmutzwassereb?hr (cbm)"), Some("Schmutzwasser"));
        assert_eq!(
            name("Niederschlagswasser (qm)"),
            Some("Niederschlagswasser")
        );
        assert_eq!(name("Niederschlagwasser"), Some("Niederschlagswasser"));
        // näher an "Niederschlag" als an "Abwasser"
        assert_eq!(name("Niederschlaaswasser"), Some("Niederschlagswasser"));
        assert_eq!(name("60-Liter-Beh?lter"), Some("Abfallgebühren"));
        assert_eq!(name("Biotonne 120-Liter-Behalter"), Some("Abfallgebühren"));
        assert_eq!(name("S2 Stra?enreinia.&"), Some("Straßenreinigung"));
        assert_eq!(name("Straßenreinigung"), Some("Straßenreinigung"));
        assert_eq!(name("Abfallgebühren"), Some("Abfallgebühren"));
        assert_eq!(name("Trinkwasser"), Some("Wasser"));
        assert_eq!(name("Gebäudeversicherung"), None);
        assert_eq!(name("Eigentumswechsel"), None);
    }

    #[test]
    fn repairs_umlauts() {
        assert_eq!(repair("Beh?lter"), "Behälter");
        assert_eq!(
            repair("Bescheid ?ber Grundbesitzabgaben"),
            "Bescheid über Grundbesitzabgaben"
        );
        assert_eq!(repair("Stra?e und geb?hr"), "Straße und gebühr");
        assert_eq!(repair("Schmutzwassereb?hr"), "Schmutzwasserebühr");
        assert_eq!(
            repair("Biotonne 120-Liter-Beh?lte"),
            "Biotonne 120-Liter-Behälte"
        );
    }

    /// Ein Bescheid, wie ihn die Texterkennung von einem schiefen Foto liest (Zahlen
    /// ausgedacht): Grundsteuer in eigener Tabelle unter ihrer Überschrift, Sonderabgaben je
    /// Zeile, danach der Gesamtbetrag und die Fälligkeiten, die nicht doppelt zählen dürfen.
    #[test]
    fn reads_a_notice_on_municipal_charges() {
        let reading = read(&rows(&[
            "Stadt Musterstadt",
            "Datum: 31. Juli 2024 Seite;",
            "Bescheid ?ber Grundbesitzabgaben 2024",
            "Festsetzungen Grundsteuer B",
            "Eigentumswechsel",
            "Jahr Zeitraum euer Messbet alter MessbetragHebesatz heue Jahressteuer alte Jahressteue",
            "2024 0108-311215426E 0.00E650.00 400.10E 000E 40010E",
            "Festsetzungen Sonderabgaben",
            "lahr Zeitraum Beschrbn Menge Menge A Anderung Taf ner Jahresbetra",
            "2024 01.08.-312 Schmutzwassereb?hr (cbm) 26a  2693.55  390 20 E 0.00E 39020 E",
            "2024  01.08-31 12 Niederschlagswasser (gm) 215  215 105  90 00E 0.00E 90.00E",
            "2024 01.08.-31.12. 60-Liter-Beh?lter  04142.32  230 00 E 000.E 23000E",
            "2024  0108.-31.12.  Biotonne 120-Liter-Beh?lte  01 34.56  1440E  000E 1440E",
            "2024 01.08.-31.12. |S2 Stra?enreinia.& 24  ' 238.50  21 18 E1 000E 21.18",
            "Winterdienst",
            "Stra?enname: Musterweg",
            "Gesamt1.144.37 E",
            "F?lligkeit 03.09.2415.11.24",
            "Grundsteuer B 200.05 E 200.05 E  400.10E",
            "Abfallaeb?hren 122.20E122.20  244.40 E",
            "Summe 572.18 E 572.19E  1.144.37 E",
        ]));
        assert_eq!(reading.title, "Bescheid über Grundbesitzabgaben 2024");
        let found: Vec<(&str, i64, Option<&str>)> = reading
            .components
            .iter()
            .map(|c| (c.label.as_str(), c.amount, c.topic.map(|t| t.name)))
            .collect();
        assert_eq!(
            found,
            vec![
                ("Grundsteuer B", 40_010, Some("Grundsteuer")),
                ("Schmutzwasserebühr (cbm)", 39_020, Some("Schmutzwasser")),
                (
                    "Niederschlagswasser (gm)",
                    9_000,
                    Some("Niederschlagswasser")
                ),
                ("60-Liter-Behälter", 23_000, Some("Abfallgebühren")),
                ("Biotonne 120-Liter-Behälte", 1_440, Some("Abfallgebühren")),
                ("Straßenreinia", 2_118, Some("Straßenreinigung")),
            ]
        );
        assert_eq!(reading.total, Some(114_437));
        assert_eq!(reading.sum(), 114_588);
        assert_eq!(reading.from, Date::new(2024, 8, 1));
        assert_eq!(reading.to, Date::new(2024, 12, 31));
    }

    #[test]
    fn reads_text_of_a_pdf() {
        let reading = read(&rows(&[
            "Grundbesitzabgabenbescheid 2025",
            "Gesamtbetrag 1.000,00 €",
            "Grundsteuer B 600,00 €",
            "Müllabfuhr 300,00 €",
            "Straßenreinigung 100,00 €",
            "Fälligkeiten",
            "Grundsteuer B 150,00 €",
        ]));
        let amounts: Vec<i64> = reading.components.iter().map(|c| c.amount).collect();
        assert_eq!(amounts, vec![60_000, 30_000, 10_000]);
        assert_eq!(reading.total, Some(100_000));
        assert_eq!(reading.from, Date::new(2025, 1, 1));
        assert_eq!(reading.to, Date::new(2025, 12, 31));
    }
}
