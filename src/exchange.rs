//! Export und Import als CSV oder JSON.
//!
//! CSV für Excel und LibreOffice: Semikolon, UTF-8 mit BOM, Dezimalkomma, Datum als
//! JJJJ-MM-TT. JSON für Skripte: eine Liste von Objekten, Beträge als Zahl in Euro.
//! Der Import erkennt das Format am Inhalt und versteht auch, was Excel beim Speichern
//! daraus macht: Windows-1252, Komma als Trennzeichen, Datum als TT.MM.JJJJ, WAHR/FALSCH.

use std::collections::HashMap;

use anyhow::anyhow;
use askama::Template;
use axum::{
    extract::Multipart,
    http::header,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::web::{AppError, PageResult, render};

/// Größte Datei für den Import
pub const UPLOAD_LIMIT: usize = 16 * 1024 * 1024;
/// Höchstens so viele Fehler zeigt die Ergebnisseite
const MAX_ERRORS: usize = 50;
const MAX_RECORDS: usize = 100_000;

pub enum Cell {
    Text(Option<String>),
    Int(Option<i64>),
    /// Cent
    Money(Option<i64>),
    Bool(bool),
}

impl Cell {
    fn csv(&self) -> String {
        match self {
            Self::Text(Some(text)) => protect(text),
            Self::Int(Some(number)) => number.to_string(),
            Self::Money(Some(cents)) => decimal(*cents, ','),
            Self::Bool(value) => if *value { "ja" } else { "nein" }.into(),
            Self::Text(None) | Self::Int(None) | Self::Money(None) => String::new(),
        }
    }

    fn json(&self) -> Value {
        match self {
            Self::Text(Some(text)) => Value::from(text.as_str()),
            Self::Int(Some(number)) => Value::from(*number),
            Self::Money(Some(cents)) => decimal(*cents, '.')
                .parse()
                .map_or(Value::Null, Value::Number),
            Self::Bool(value) => Value::from(*value),
            Self::Text(None) | Self::Int(None) | Self::Money(None) => Value::Null,
        }
    }
}

/// Excel führt Zellen, die mit = + - @ beginnen, als Formel aus. Ein Apostroph davor macht
/// sie zu Text. Wichtig, weil Verwendungszwecke von Fremden stammen. Der Import entfernt es.
fn protect(text: &str) -> String {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

/// -123456 → "-1234,56"
fn decimal(cents: i64, separator: char) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let value = cents.unsigned_abs();
    format!("{sign}{}{separator}{:02}", value / 100, value % 100)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct FormatQuery {
    pub format: String,
}

pub struct Table {
    /// Dateiname ohne Endung
    name: String,
    columns: &'static [&'static str],
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    pub fn new(name: impl Into<String>, columns: &'static [&'static str]) -> Self {
        Self {
            name: name.into(),
            columns,
            rows: Vec::new(),
        }
    }

    /// Als Datei zum Herunterladen, `format` "json" oder sonst CSV
    pub fn download(&self, format: &str) -> Result<Response, AppError> {
        let (content_type, extension, body) = if format == "json" {
            ("application/json", "json", self.json()?)
        } else {
            ("text/csv; charset=utf-8", "csv", self.csv()?)
        };
        let disposition = format!("attachment; filename=\"{}.{extension}\"", self.name);
        Ok((
            [
                (header::CONTENT_TYPE, content_type.to_owned()),
                (header::CONTENT_DISPOSITION, disposition),
            ],
            body,
        )
            .into_response())
    }

    fn csv(&self) -> anyhow::Result<Vec<u8>> {
        let mut writer = csv::WriterBuilder::new()
            .delimiter(b';')
            .terminator(csv::Terminator::CRLF)
            .from_writer(b"\xEF\xBB\xBF".to_vec());
        writer.write_record(self.columns)?;
        for row in &self.rows {
            writer.write_record(row.iter().map(Cell::csv))?;
        }
        writer.into_inner().map_err(|error| anyhow!("CSV: {error}"))
    }

    fn json(&self) -> anyhow::Result<Vec<u8>> {
        let rows: Vec<Value> = self
            .rows
            .iter()
            .map(|row| {
                let object: Map<String, Value> = self
                    .columns
                    .iter()
                    .zip(row)
                    .map(|(column, cell)| ((*column).to_owned(), cell.json()))
                    .collect();
                Value::Object(object)
            })
            .collect();
        let mut body = serde_json::to_vec_pretty(&rows)?;
        body.push(b'\n');
        Ok(body)
    }
}

/// Eine Zeile der CSV-Datei oder ein Objekt aus der JSON-Liste
pub struct Record {
    /// "Zeile 3" oder "Eintrag 3", für Meldungen
    pub place: String,
    values: HashMap<String, Value>,
}

impl Record {
    /// Text einer Spalte ohne Leerraum am Rand. `None`, wenn es die Spalte nicht gibt.
    pub fn field(&self, key: &str) -> Option<String> {
        let text = match self.values.get(key)? {
            Value::String(text) => text.trim().to_owned(),
            Value::Null => String::new(),
            Value::Bool(value) => if *value { "ja" } else { "nein" }.to_owned(),
            other => other.to_string(),
        };
        Some(match text.strip_prefix('\'') {
            Some(rest) if rest.starts_with(['=', '+', '-', '@']) => rest.to_owned(),
            _ => text,
        })
    }

    /// Nicht leerer Text einer Spalte
    pub fn text(&self, key: &str) -> Option<String> {
        self.field(key).filter(|text| !text.is_empty())
    }

    /// Übernimmt den Wert einer Spalte, wenn es sie in der Datei gibt.
    pub fn set(&self, key: &str, target: &mut String) {
        if let Some(value) = self.field(key) {
            *target = value;
        }
    }

    /// Wie `set`, für Beträge. JSON-Zahlen bekommen ein Dezimalkomma, damit "1.5" nicht
    /// als Tausenderpunkt gilt.
    pub fn set_amount(&self, key: &str, target: &mut String) {
        match self.values.get(key) {
            Some(Value::Number(number)) => *target = number.to_string().replace('.', ","),
            _ => self.set(key, target),
        }
    }
}

/// "31.1.2026" oder "31.01.26" → "2026-01-31", andere Schreibweisen bleiben, wie sie sind.
/// Den Kalender prüft danach die eigentliche Auswertung.
pub fn iso_date(input: &str) -> String {
    let input = input.trim();
    let parts: Vec<&str> = input.split('.').collect();
    match parts.as_slice() {
        [day, month, year] if year.len() == 4 => format!("{year}-{month:0>2}-{day:0>2}"),
        [day, month, year] if year.len() == 2 => format!("20{year}-{month:0>2}-{day:0>2}"),
        _ => input.to_owned(),
    }
}

/// Liest die Datei aus dem Formularfeld "datei".
pub async fn upload(mut multipart: Multipart) -> Result<Vec<u8>, String> {
    let error = |error: axum::extract::multipart::MultipartError| {
        format!("Hochladen fehlgeschlagen: {}", error.body_text())
    };
    while let Some(field) = multipart.next_field().await.map_err(error)? {
        if field.name() == Some("datei") {
            let bytes = field.bytes().await.map_err(error)?;
            if bytes.is_empty() {
                break;
            }
            return Ok(bytes.to_vec());
        }
    }
    Err("Bitte eine Datei auswählen.".into())
}

/// CSV oder JSON, erkannt am ersten Zeichen
pub fn parse(bytes: &[u8]) -> Result<Vec<Record>, String> {
    let text = decode(bytes);
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Err("Die Datei ist leer.".into());
    }
    let records = if text.trim_start().starts_with('[') {
        let rows: Vec<Map<String, Value>> = serde_json::from_str(text)
            .map_err(|error| format!("Die Datei ist kein gültiges JSON: {error}"))?;
        rows.into_iter()
            .enumerate()
            .map(|(index, row)| Record {
                place: format!("Eintrag {}", index + 1),
                values: row
                    .into_iter()
                    .map(|(key, value)| (normalize(&key), value))
                    .collect(),
            })
            .collect()
    } else {
        parse_csv(text)?
    };
    if records.len() > MAX_RECORDS {
        return Err(format!("Höchstens {MAX_RECORDS} Zeilen auf einmal."));
    }
    Ok(records)
}

fn parse_csv(text: &str) -> Result<Vec<Record>, String> {
    // Mit \r\n zählt der CSV-Leser die Zeilen falsch
    let text = text.replace("\r\n", "\n");
    // Bei Gleichstand gewinnt das Semikolon
    let first_line = text.lines().next().unwrap_or_default();
    let candidates = *b"\t,;";
    let delimiter = candidates
        .into_iter()
        .max_by_key(|delimiter| first_line.bytes().filter(|b| b == delimiter).count())
        .unwrap_or(b';');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(text.as_bytes());
    let error = |error: csv::Error| format!("Die Datei ist kein gültiges CSV: {error}");
    let headers: Vec<String> = reader
        .headers()
        .map_err(error)?
        .iter()
        .map(normalize)
        .collect();
    let mut records = Vec::new();
    for row in reader.records() {
        let row = row.map_err(error)?;
        if row.iter().all(|value| value.trim().is_empty()) {
            continue;
        }
        let line = row.position().map_or(0, csv::Position::line);
        records.push(Record {
            place: format!("Zeile {line}"),
            values: headers
                .iter()
                .cloned()
                .zip(row.iter().map(Value::from))
                .collect(),
        });
    }
    Ok(records)
}

/// Spaltennamen ohne Rücksicht auf Groß-/Kleinschreibung, Leerzeichen statt _ erlaubt
fn normalize(name: &str) -> String {
    name.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .to_lowercase()
        .replace([' ', '-'], "_")
}

/// Excel speichert „CSV (Trennzeichen-getrennt)“ als Windows-1252 statt UTF-8.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&byte| windows_1252(byte)).collect(),
    }
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// Ergebnis eines Imports: alle Fehler oder die Zusammenfassung
#[derive(Default)]
pub struct Outcome {
    pub errors: Vec<String>,
    pub summary: Vec<String>,
}

#[derive(Template)]
#[template(path = "import.html")]
struct ImportPage<'a> {
    nav: &'static str,
    title: &'a str,
    back: &'a str,
    errors: Vec<String>,
    summary: &'a [String],
}

impl Outcome {
    /// Liest die hochgeladene Datei. Fehler landen in `errors`.
    pub async fn records(&mut self, multipart: Multipart) -> Vec<Record> {
        match upload(multipart).await.and_then(|bytes| parse(&bytes)) {
            Ok(records) if records.is_empty() => {
                self.errors.push("Die Datei enthält keine Zeilen.".into());
                records
            }
            Ok(records) => records,
            Err(message) => {
                self.errors.push(message);
                Vec::new()
            }
        }
    }

    pub fn error(&mut self, record: &Record, message: impl std::fmt::Display) {
        self.errors.push(format!("{}: {message}", record.place));
    }

    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Ergebnisseite. Bei Fehlern hat der Import nichts gespeichert.
    pub fn render(&self, nav: &'static str, title: &str, back: &str) -> PageResult {
        let mut errors: Vec<String> = self.errors.iter().take(MAX_ERRORS).cloned().collect();
        if self.errors.len() > MAX_ERRORS {
            errors.push(format!("… und {} weitere", self.errors.len() - MAX_ERRORS));
        }
        render(&ImportPage {
            nav,
            title,
            back,
            errors,
            summary: &self.summary,
        })
    }
}

/// "3 neu, 1 geändert" ohne die Teile, die 0 sind
pub fn counts(parts: &[(usize, &str)]) -> String {
    let parts: Vec<String> = parts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
    if parts.is_empty() {
        "keine Änderungen".into()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_excel_friendly_csv() {
        let mut table = Table::new("t", &["text", "betrag", "aktiv"]);
        table.rows.push(vec![
            Cell::Text(Some("=HYPERLINK(1);\"x\"".into())),
            Cell::Money(Some(-123456)),
            Cell::Bool(true),
        ]);
        table.rows.push(vec![
            Cell::Text(None),
            Cell::Money(Some(5)),
            Cell::Bool(false),
        ]);
        let csv = String::from_utf8(table.csv().unwrap()).unwrap();
        assert_eq!(
            csv,
            "\u{feff}text;betrag;aktiv\r\n\"'=HYPERLINK(1);\"\"x\"\"\";-1234,56;ja\r\n;0,05;nein\r\n"
        );
    }

    #[test]
    fn json_keeps_column_order() {
        let mut table = Table::new("t", &["zweck", "betrag"]);
        table
            .rows
            .push(vec![Cell::Text(None), Cell::Money(Some(100))]);
        let json = String::from_utf8(table.json().unwrap()).unwrap();
        assert_eq!(
            json,
            "[\n  {\n    \"zweck\": null,\n    \"betrag\": 1.0\n  }\n]\n"
        );
    }

    #[test]
    fn money_in_json_is_a_number() {
        assert_eq!(Cell::Money(Some(-123456)).json().to_string(), "-1234.56");
        assert_eq!(Cell::Money(Some(5)).json().to_string(), "0.05");
        assert_eq!(Cell::Money(None).json(), Value::Null);
    }

    #[test]
    fn reads_csv_from_excel() {
        // Windows-1252, Komma als Trennzeichen, Kopfzeile in anderer Schreibweise
        let bytes = b"Name,Betrag Min,Aktiv\r\nM\xfcller,\"1.234,5\",WAHR\r\n,,\r\n'=1,,\r\n";
        let records = parse(bytes).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].place, "Zeile 2");
        assert_eq!(records[0].text("name").as_deref(), Some("Müller"));
        let mut amount = String::new();
        records[0].set_amount("betrag_min", &mut amount);
        assert_eq!(amount, "1.234,5");
        assert_eq!(records[1].text("name").as_deref(), Some("=1"));
        assert_eq!(records[1].field("fehlt"), None);
        assert_eq!(records[1].field("aktiv").as_deref(), Some(""));
    }

    #[test]
    fn reads_json() {
        let records =
            parse(br#"[{"Name": "A", "betrag": 1.5, "aktiv": false, "x": null}]"#).unwrap();
        assert_eq!(records[0].place, "Eintrag 1");
        let mut amount = String::new();
        records[0].set_amount("betrag", &mut amount);
        assert_eq!(amount, "1,5");
        assert_eq!(records[0].field("x").as_deref(), Some(""));
        assert!(parse(b"[{\"a\": ").is_err());
        assert!(parse(b"  ").is_err());
    }

    #[test]
    fn converts_dates() {
        assert_eq!(iso_date("31.1.2026"), "2026-01-31");
        assert_eq!(iso_date("01.03.26"), "2026-03-01");
        assert_eq!(iso_date("2026-03-01"), "2026-03-01");
    }
}
