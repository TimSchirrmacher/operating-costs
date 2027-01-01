//! Eine ganze Abrechnung als eine Datei (JSON): Kostenpositionen, Belege, Zähler mit Ständen,
//! Zeitraum, Texte und Mietzeiten mit Einzelbeträgen und Vorauszahlungen, also nur die
//! Eingaben: das Ergebnis rechnet die Abrechnung. Zum Übernehmen älterer Abrechnungen, etwa
//! aus der bisherigen Tabelle, und als Export einer Abrechnung, der sich wieder importieren
//! lässt.
//!
//! Beträge und Stände als Text mit Dezimalkomma ("1562,45") oder als JSON-Zahl, Daten als
//! JJJJ-MM-TT.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::{Map, Value};

use crate::{
    calc::{Key, Outcome},
    co2,
    format::amount_input,
    labor,
    model::{self, MeterRow, Settings, vacancy_key},
    split,
    statement::View,
};

/// Kennung im Feld "art"
pub const KIND: &str = "nebenkostenabrechnung";
pub const VERSION: u32 = 1;

/// Text, Zahl oder leer. Zahlen bekommen ein Dezimalkomma, damit "1.5" nicht als
/// Tausenderpunkt gilt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text(pub String);

impl Text {
    pub fn as_str(&self) -> &str {
        self.0.trim()
    }

    pub fn is_empty(&self) -> bool {
        self.as_str().is_empty()
    }

    /// Cent als "1234,56"
    pub fn cents(cents: i64) -> Self {
        Self(amount_input(cents))
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::String(text) => Ok(Self(text)),
            Value::Number(number) => Ok(Self(number.to_string().replace('.', ","))),
            Value::Null => Ok(Self::default()),
            other => Err(D::Error::custom(format!(
                "„{other}“ ist weder Text noch Zahl"
            ))),
        }
    }
}

impl Serialize for Text {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Bundle {
    /// "nebenkostenabrechnung"
    pub art: String,
    pub version: u32,
    /// Name oder Straße des Objekts, zur Kontrolle
    pub objekt: String,
    /// Erster und letzter Tag des Abrechnungszeitraums
    pub von: String,
    pub bis: String,
    /// Datum der Schreiben
    pub datum: String,
    /// Einheiten der Abrechnung, wie unter Objekte benannt
    pub einheiten: Vec<String>,
    /// Texte und Einstellungen wie im Formular der Abrechnung; fehlende gelten wie bei einer
    /// neuen Abrechnung
    pub einstellungen: Map<String, Value>,
    /// Eingaben zu den CO₂-Kosten, wie im Formular der Abrechnung
    #[serde(skip_serializing_if = "Option::is_none")]
    pub co2: Option<co2::Input>,
    pub positionen: Vec<Position>,
    pub belege: Vec<Cost>,
    pub zaehler: Vec<Meter>,
    pub mietverhaeltnisse: Vec<Tenancy>,
    /// Bescheide der Sammelpositionen aus Dateien vor 0.16.0: Belege ohne `aufteilung` werden
    /// im Verhältnis ihrer Beträge aufgeteilt
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bescheide: Vec<Notice>,
}

/// Bescheid einer Sammelposition (z. B. Grundbesitzabgaben)
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Notice {
    /// Sammelposition
    pub position: String,
    pub titel: String,
    /// Gilt ab
    pub von: String,
    /// Ende laut Bescheid, nur zur Information
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bis: String,
    /// Gesamtbetrag laut Bescheid, zur Kontrolle
    #[serde(skip_serializing_if = "Text::is_empty")]
    pub gesamt: Text,
    pub anteile: Vec<NoticeShare>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct NoticeShare {
    pub bezeichnung: String,
    pub betrag: Text,
    /// Unterposition; leer: wird nicht umgelegt
    pub position: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Position {
    pub name: String,
    /// "area" (Wohnfläche), "units" (Wohneinheiten), "consumption" (Verbrauch) oder "direct"
    /// (Einzelbetrag je Mietverhältnis)
    pub schluessel: String,
    /// Bei Verbrauch: Art der Zähler, z. B. "Wasser"
    #[serde(skip_serializing_if = "String::is_empty")]
    pub zaehlerart: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub messeinheit: String,
    /// Betriebskostenart nach § 2 BetrKV, 1 bis 17
    pub kostenart: Option<i16>,
    pub reihenfolge: Option<i32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notiz: String,
    /// Abrechnungsart: "monthly", "quarterly", "half_yearly" oder "yearly" (Standard)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub abrechnung: String,
    /// Sammelposition, deren Belege auch auf diese Position aufgeteilt werden
    #[serde(skip_serializing_if = "String::is_empty")]
    pub teil_von: String,
    /// Steuerbescheinigung: "household" (haushaltsnah), "craft" (Handwerker) oder "none"
    #[serde(skip_serializing_if = "String::is_empty")]
    pub leistung: String,
    /// Anteil der Arbeitskosten in Prozent, für Belege ohne eigene Angabe
    #[serde(skip_serializing_if = "Text::is_empty")]
    pub arbeitsanteil: Text,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Cost {
    pub position: String,
    /// Leistungszeitraum
    pub von: String,
    pub bis: String,
    pub betrag: Text,
    /// Rechnung wie "1699,13*85/365"; geht genau in die Abrechnung ein, der Betrag ist dann
    /// nur zur Information
    #[serde(skip_serializing_if = "String::is_empty")]
    pub rechnung: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notiz: String,
    /// Davon Arbeitskosten laut Rechnung
    #[serde(skip_serializing_if = "Text::is_empty")]
    pub arbeitskosten: Text,
    /// Bei Sammelpositionen die Beträge der Unterpositionen; was fehlt, wird nicht umgelegt
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aufteilung: Vec<CostShare>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct CostShare {
    /// Unterposition
    pub position: String,
    pub betrag: Text,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Meter {
    /// Leer oder "Hauptzähler" für einen Zähler des Objekts
    pub einheit: String,
    pub zaehlerart: String,
    pub zaehler: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub nummer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub messeinheit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub eingebaut: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ausgebaut: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notiz: String,
    /// Abgelesene Stände, jeweils am Ende des Tages
    pub staende: Vec<Reading>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Reading {
    pub datum: String,
    pub stand: Text,
}

/// Ein Abschnitt einer Einheit im Zeitraum: ein Mietverhältnis oder Leerstand
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tenancy {
    pub einheit: String,
    pub mieter: String,
    /// Mietzeit im Abrechnungszeitraum
    pub von: String,
    pub bis: String,
    /// Leerstand: kein Schreiben, nur Einzelbeträge wie die Heizkosten der leeren Wohnung
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub leerstand: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sprache: String,
    /// "sie", "du" oder "ihr", leer = Vorgabe des Mietverhältnisses
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ansprache: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub empfaenger: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub anrede: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub zusatz: String,
    /// Summe der Vorauszahlungen, auch als Rechnung "12*247,20". Weicht sie von den Sollmieten
    /// der Eingangskontrolle ab, gilt sie als abweichende Summe.
    #[serde(skip_serializing_if = "Text::is_empty")]
    pub vorauszahlungen: Text,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vorauszahlungen_text: String,
    /// Einzelbeträge je Kostenposition (Name), z. B. Heizungskosten
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub einzelbetraege: BTreeMap<String, Text>,
    /// Neue Vorauszahlung: "nein" (Standard beim Import), "auto" oder "betrag"
    #[serde(skip_serializing_if = "String::is_empty")]
    pub anpassung: String,
    #[serde(skip_serializing_if = "Text::is_empty")]
    pub neue_vorauszahlung: Text,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub neue_ab: String,
}

/// Liest die Datei. Fehler sind für die Ergebnisseite formuliert.
pub fn parse(bytes: &[u8]) -> Result<Bundle, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "Die Datei ist kein UTF-8-Text. Erwartet wird JSON.".to_owned())?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if !text.starts_with('{') {
        return Err(
            "Die Datei ist keine Abrechnung im JSON-Format (erwartet wird ein Objekt mit \
             \"art\": \"nebenkostenabrechnung\")."
                .into(),
        );
    }
    let bundle: Bundle = serde_json::from_str(text)
        .map_err(|error| format!("Die Datei ist kein gültiges JSON: {error}"))?;
    if bundle.art != KIND {
        return Err(format!(
            "Die Datei ist keine Abrechnung: \"art\" muss \"{KIND}\" sein."
        ));
    }
    if bundle.version > VERSION {
        return Err(format!(
            "Die Datei hat Version {}, verstanden wird bis Version {VERSION}.",
            bundle.version
        ));
    }
    Ok(bundle)
}

/// Umlageschlüssel aus dem Code oder der Bezeichnung
pub fn key(text: &str) -> Option<Key> {
    let text = text.trim().to_lowercase();
    Key::parse(&text).or(match text.as_str() {
        "wohnfläche" | "m² wohnfläche" | "fläche" => Some(Key::Area),
        "wohneinheiten" | "je wohneinheit" | "einheiten" => Some(Key::Units),
        "verbrauch" | "m³ verbrauch" | "verbrauch laut zähler" => Some(Key::Consumption),
        "einzelbetrag" | "lt. abrechnung" | "laut abrechnung" => Some(Key::Direct),
        _ => None,
    })
}

/// Einstellungen einer neuen Abrechnung, überschrieben mit den nicht leeren aus der Datei
pub fn settings(given: &Map<String, Value>) -> Result<Settings, String> {
    let mut base = serde_json::to_value(Settings::defaults()).map_err(|e| e.to_string())?;
    if let Value::Object(base) = &mut base {
        for (key, value) in given {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string().replace('.', ","),
                Value::Null => continue,
                other => return Err(format!("einstellungen.{key}: „{other}“ ist kein Text")),
            };
            if !base.contains_key(key) {
                return Err(format!("einstellungen.{key} gibt es nicht"));
            }
            if !text.trim().is_empty() {
                base.insert(key.clone(), Value::String(text));
            }
        }
    }
    serde_json::from_value(base).map_err(|e| e.to_string())
}

/// Die Abrechnung als Datei: alles, was sie zum Rechnen braucht
pub fn export(view: &View, meters: &[MeterRow], readings: &[crate::calc::Reading]) -> Bundle {
    let outcome: &Outcome = &view.outcome;
    let statement = &view.statement;
    let period = (statement.from, statement.to);
    let position_name = |id: i32| {
        view.positions
            .iter()
            .find(|p| p.id == id)
            .map_or_else(String::new, |p| p.name.clone())
    };
    let positionen = view
        .positions
        .iter()
        .map(|p| Position {
            name: p.name.clone(),
            schluessel: p.key.code().into(),
            zaehlerart: p.meter_kind.clone(),
            messeinheit: if p.key == Key::Consumption {
                p.meter_unit.clone()
            } else {
                String::new()
            },
            kostenart: p.cost_type,
            reihenfolge: Some(p.sort),
            notiz: p.note.clone(),
            abrechnung: p.billing.code().into(),
            teil_von: p.parent_id.map(&position_name).unwrap_or_default(),
            leistung: p.labor_kind.map_or("", labor::Kind::code).into(),
            arbeitsanteil: p.labor_percent.map(Text::cents).unwrap_or_default(),
        })
        .collect();
    let belege = view
        .costs
        .iter()
        .filter(|c| c.from <= period.1 && c.to >= period.0)
        .map(|c| Cost {
            position: position_name(c.position_id),
            von: c.from.iso(),
            bis: c.to.iso(),
            betrag: Text::cents(c.amount),
            rechnung: c.formula.clone(),
            notiz: c.note.clone(),
            arbeitskosten: c.labor.map(Text::cents).unwrap_or_default(),
            aufteilung: split::find(&c.calc(), &view.known)
                .filter(|_| view.groups.contains(&c.position_id))
                .map(|found| {
                    found
                        .shares
                        .iter()
                        .filter(|(_, micro)| *micro != 0)
                        .map(|(id, micro)| CostShare {
                            position: position_name(*id),
                            betrag: Text(exact(*micro)),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect();
    let zaehler = meters
        .iter()
        .filter(|m| m.unit_id.is_none_or(|u| statement.unit_ids.contains(&u)))
        .map(|m| Meter {
            einheit: m
                .unit_id
                .map_or_else(|| "Hauptzähler".to_owned(), |u| view.unit_name(u)),
            zaehlerart: m.kind.clone(),
            zaehler: m.name.clone(),
            nummer: m.number.clone(),
            messeinheit: String::new(),
            eingebaut: m.installed.map(|d| d.iso()).unwrap_or_default(),
            ausgebaut: m.removed.map(|d| d.iso()).unwrap_or_default(),
            notiz: m.note.clone(),
            staende: readings
                .iter()
                .filter(|r| r.meter_id == m.id && !r.estimated)
                .map(|r| Reading {
                    datum: r.date.iso(),
                    stand: Text(crate::format::decimal(r.value)),
                })
                .collect(),
        })
        .collect();
    let mut mietverhaeltnisse = Vec::new();
    for part in &outcome.parts {
        let unit = view.unit_name(part.unit_id);
        let Some(contract_id) = part.contract_id else {
            let key = vacancy_key(part.unit_id, part.from);
            let einzelbetraege = view
                .statement
                .vacancy_direct
                .get(&key)
                .map(|values| {
                    values
                        .iter()
                        .filter(|(_, v)| !v.trim().is_empty())
                        .map(|(id, v)| (position_name(id.parse().unwrap_or(0)), Text(v.clone())))
                        .filter(|(name, _)| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            mietverhaeltnisse.push(Tenancy {
                einheit: unit,
                mieter: "Leerstand".into(),
                von: part.from.iso(),
                bis: part.to.iso(),
                leerstand: true,
                einzelbetraege,
                ..Tenancy::default()
            });
            continue;
        };
        let letter = view.letter_for(contract_id);
        let inputs = letter.map(|l| l.inputs.clone()).unwrap_or_default();
        let tenant = view
            .contract(contract_id)
            .map_or_else(String::new, |c| c.tenant().to_owned());
        mietverhaeltnisse.push(Tenancy {
            einheit: unit,
            mieter: tenant,
            von: part.from.iso(),
            bis: part.to.iso(),
            leerstand: false,
            sprache: letter
                .map(|l| view.language(l).to_owned())
                .unwrap_or_default(),
            ansprache: letter
                .map(|l| l.inputs.tone().code().to_owned())
                .unwrap_or_default(),
            empfaenger: inputs.empfaenger,
            anrede: inputs.anrede,
            zusatz: inputs.zusatz,
            vorauszahlungen: if part.prepayments.overridden {
                Text(inputs.vorauszahlungen)
            } else {
                Text::cents(part.prepayments.total)
            },
            vorauszahlungen_text: if part.prepayments.overridden {
                inputs.vorauszahlungen_text
            } else {
                String::new()
            },
            einzelbetraege: inputs
                .direkt
                .iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(id, v)| (position_name(id.parse().unwrap_or(0)), Text(v.clone())))
                .filter(|(name, _)| !name.is_empty())
                .collect(),
            anpassung: inputs.anpassung,
            neue_vorauszahlung: Text(inputs.neue_vorauszahlung),
            neue_ab: inputs.neue_ab,
        });
    }
    let einstellungen = match serde_json::to_value(&statement.settings) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    Bundle {
        art: KIND.into(),
        version: VERSION,
        objekt: view.property.name.clone(),
        von: statement.from.iso(),
        bis: statement.to.iso(),
        datum: statement.letter_date.iso(),
        einheiten: statement
            .unit_ids
            .iter()
            .map(|id| view.unit_name(*id))
            .collect(),
        einstellungen,
        co2: Some(statement.co2.clone()).filter(|co2| *co2 != co2::Input::default()),
        positionen,
        belege,
        zaehler,
        mietverhaeltnisse,
        bescheide: Vec::new(),
    }
}

/// Betrag in Euro mit so vielen Stellen, wie er braucht, mindestens zwei
fn exact(micro: i128) -> String {
    let digits = format!("{:09}", micro.abs());
    let (euros, fraction) = digits.split_at(digits.len() - 8);
    let fraction = fraction.trim_end_matches('0');
    let sign = if micro < 0 { "-" } else { "" };
    format!("{sign}{euros},{fraction:0<2}")
}

/// Ist der Text derselbe Name, ohne Rücksicht auf Groß- und Kleinschreibung?
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Haben zwei Namen ein Wort gemeinsam (mindestens drei Buchstaben), etwa "Muster" in
/// "Erika Muster"?
pub fn share_a_name(a: &str, b: &str) -> bool {
    const COMMON: [&str; 9] = [
        "und",
        "and",
        "herr",
        "frau",
        "familie",
        "studenten",
        "wohngemeinschaft",
        "von",
        "der",
    ];
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphabetic())
            .filter(|w| w.chars().count() >= 3)
            .map(str::to_lowercase)
            .filter(|w| !COMMON.contains(&w.as_str()))
            .collect()
    };
    let b = words(b);
    words(a).iter().any(|w| b.contains(w))
}

/// Schreibt `vorauszahlungen` wie "12*247,20" für das Schreiben: "12 × 247,20 €"
pub fn schedule_text(formula: &str) -> String {
    let text = formula.trim().trim_end_matches('€').trim();
    if !crate::formula::is_formula(text) {
        return match crate::formula::evaluate(text).ok().flatten() {
            Some(cents) => format!("{} €", crate::format::amount(cents)),
            None => text.to_owned(),
        };
    }
    let parts: Vec<String> = text
        .split('+')
        .map(|part| {
            let part = part.trim();
            match part.split_once(['*', '×']) {
                Some((months, amount)) => {
                    let amount = crate::formula::evaluate(amount)
                        .ok()
                        .flatten()
                        .map_or_else(|| amount.trim().to_owned(), crate::format::amount);
                    format!("{} × {amount} €", months.trim())
                }
                None => match crate::formula::evaluate(part).ok().flatten() {
                    Some(cents) => format!("{} €", crate::format::amount(cents)),
                    None => part.to_owned(),
                },
            }
        })
        .collect();
    parts.join(" + ")
}

/// Leerstands-Einzelbeträge einer Abrechnung als Text je Position
pub fn vacancy_values(
    values: &BTreeMap<String, Text>,
    positions: &[model::PositionRow],
) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for (name, value) in values {
        let position = positions
            .iter()
            .find(|p| same(&p.name, name))
            .ok_or_else(|| format!("Kostenposition „{name}“ gibt es nicht"))?;
        if position.key != Key::Direct {
            return Err(format!(
                "„{name}“ wird nicht als Einzelbetrag verteilt, sondern nach {}",
                position.key.label()
            ));
        }
        crate::formula::evaluate(value.as_str())?;
        if !value.is_empty() {
            map.insert(position.id.to_string(), value.as_str().to_owned());
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_numbers_and_text() {
        let bundle = parse(
            br#"{"art": "nebenkostenabrechnung", "version": 1, "von": "2024-06-01",
                 "belege": [{"position": "Wasser", "betrag": 709.41}],
                 "zaehler": [{"zaehlerart": "Wasser", "staende": [{"datum": "2024-06-01", "stand": 447.59}]}],
                 "mietverhaeltnisse": [{"einheit": "EG", "einzelbetraege": {"Heizung": "1562,45"}}]}"#,
        )
        .unwrap();
        assert_eq!(bundle.belege[0].betrag.as_str(), "709,41");
        assert_eq!(bundle.zaehler[0].staende[0].stand.as_str(), "447,59");
        assert_eq!(
            bundle.mietverhaeltnisse[0].einzelbetraege["Heizung"].as_str(),
            "1562,45"
        );
        assert!(parse(br#"{"art": "anders"}"#).is_err());
        assert!(parse(b"[]").is_err());
        assert!(parse(br#"{"art": "nebenkostenabrechnung", "version": 9}"#).is_err());
    }

    #[test]
    fn merges_settings_and_keys() {
        let given: Map<String, Value> =
            serde_json::from_str(r#"{"hinweis": "Zur Information", "gruss": "", "schwelle": 100}"#)
                .unwrap();
        let settings = settings(&given).unwrap();
        assert_eq!(settings.hinweis, "Zur Information");
        assert_eq!(settings.gruss, "Viele Grüße");
        assert_eq!(settings.schwelle, "100");
        assert!(super::settings(&serde_json::from_str(r#"{"x": "1"}"#).unwrap()).is_err());
        assert_eq!(key("m² Wohnfläche"), Some(Key::Area));
        assert_eq!(key("consumption"), Some(Key::Consumption));
        assert_eq!(key("lt. Abrechnung"), Some(Key::Direct));
        assert_eq!(key("?"), None);
    }

    #[test]
    fn exports_groups_and_shares() {
        let view = crate::statement::sample::view();
        let bundle = export(&view, &[], &[]);
        let child = bundle
            .positionen
            .iter()
            .find(|p| p.name == "Straßenreinigung")
            .unwrap();
        assert_eq!(child.teil_von, "Grundbesitzabgaben");
        // Beleg 5 übernimmt die Aufteilung von Beleg 4, die Datei nennt sie bei beiden
        let shared: Vec<&Cost> = bundle
            .belege
            .iter()
            .filter(|c| !c.aufteilung.is_empty())
            .collect();
        assert_eq!(shared.len(), 2);
        assert_eq!(shared[1].position, "Grundbesitzabgaben");
        assert_eq!(shared[1].aufteilung[0].position, "Straßenreinigung");
        assert_eq!(shared[1].aufteilung[0].betrag.as_str(), "10,00");
        let json = serde_json::to_vec(&bundle).unwrap();
        assert_eq!(parse(&json).unwrap().belege.len(), bundle.belege.len());
        assert_eq!(exact(-1_234_567_890), "-12,3456789");
        assert_eq!(exact(5_000_000), "0,05");
    }

    #[test]
    fn matches_names_and_writes_schedules() {
        assert!(share_a_name("Muster", "Erika Muster"));
        assert!(share_a_name(
            "A. Beispiel, B. Probe und C. Test",
            "Studenten-WG Beispiel, Probe, Muster"
        ));
        assert!(!share_a_name("Muster", "Studenten-WG Beispiel, Probe"));
        assert!(!share_a_name(
            "Erika und Max Muster",
            "Anna und Ben Beispiel"
        ));
        assert_eq!(schedule_text("12*247,20"), "12 × 247,20 €");
        assert_eq!(
            schedule_text("2*200+10*230 €"),
            "2 × 200,00 € + 10 × 230,00 €"
        );
        assert_eq!(schedule_text("7,5*200"), "7,5 × 200,00 €");
        assert_eq!(schedule_text("370"), "370,00 €");
    }
}
