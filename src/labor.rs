//! Steuerbescheinigung für die Mieter nach § 35a EStG: welche Kostenpositionen haushaltsnahe
//! Dienstleistungen oder Handwerkerleistungen sind und wie viel davon Arbeitskosten. Aufbau nach
//! dem Muster im Anwendungsschreiben des BMF vom 09.11.2016 (Anlage 2), Einordnung nach der Liste
//! dort (Anlage 1).

use crate::calc::{Total, round_div};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    None,
    /// § 35a Abs. 2 EStG
    Household,
    /// § 35a Abs. 3 EStG
    Craft,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::None, Self::Household, Self::Craft];

    pub fn code(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Household => "household",
            Self::Craft => "craft",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "nicht begünstigt",
            Self::Household => "Haushaltsnahe Dienstleistung",
            Self::Craft => "Handwerkerleistung",
        }
    }
}

/// Hundert Prozent in Hundertsteln
pub const WHOLE: i64 = 10_000;

/// Vorschlag nach dem Namen, sonst nach der Betriebskostenart (§ 2 BetrKV). Heizkosten nicht:
/// Ihre Arbeitskosten bescheinigt der Messdienst.
pub fn suggest(name: &str, cost_type: Option<i16>) -> Kind {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&[
        "müll",
        "abfall",
        "versicherung",
        "steuer",
        "ablesung",
        "notruf",
    ]) {
        return Kind::None;
    }
    if has(&[
        "schornstein",
        "kaminkehr",
        "feuerstätt",
        "wartung",
        "dachrinne",
        "legionell",
        "trinkwasserprüf",
        "trinkwasseruntersuch",
        "feuerlösch",
    ]) {
        return Kind::Craft;
    }
    if has(&[
        "hausmeister",
        "hauswart",
        "garten",
        "grünpflege",
        "winterdienst",
        "schneeräum",
        "gehweg",
        "hausreinigung",
        "treppenreinigung",
        "treppenhausreinigung",
        "gebäudereinigung",
        "ungeziefer",
        "schädling",
    ]) {
        return Kind::Household;
    }
    match cost_type {
        Some(7 | 12) => Kind::Craft,
        Some(9 | 10 | 14) => Kind::Household,
        _ => Kind::None,
    }
}

/// Arbeitskosten einer Kostenposition im Zeitraum
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Labor {
    pub amount: i64,
    /// Belege ohne Angabe der Arbeitskosten, sie zählen nicht mit
    pub missing: Vec<i32>,
}

/// `percent` in Hundertsteln gilt für Belege ohne eigene Angabe. `receipt` nennt je Beleg der
/// Rechnung den Beleg und davon Arbeitskosten und Betrag, wenn sie eingetragen sind.
pub fn labor(
    kind: Kind,
    percent: Option<i64>,
    total: &Total,
    receipt: impl Fn(i32) -> (i32, Option<(i64, i64)>),
) -> Labor {
    let billed = total.billed();
    let percent = match (kind, percent) {
        (Kind::None, _) => return Labor::default(),
        (Kind::Household, None) => Some(WHOLE),
        (_, percent) => percent,
    };
    if total.prorated.is_empty() {
        let amount = percent.map_or(0, |percent| part_of(billed, percent, WHOLE));
        return Labor {
            amount,
            missing: Vec::new(),
        };
    }
    // Vom Gesamtbetrag abziehen, was nicht zählt: So bleiben ohne Material genau die Kosten übrig
    let mut other = 0;
    let mut missing = Vec::new();
    let mut counted = false;
    for prorated in &total.prorated {
        let (id, stated) = receipt(prorated.cost_id);
        match (stated.filter(|(_, amount)| *amount != 0), percent) {
            (Some((labor, amount)), _) => {
                counted = true;
                other += part_of(prorated.amount, amount - labor, amount);
            }
            (None, Some(percent)) => {
                counted = true;
                other += part_of(prorated.amount, WHOLE - percent, WHOLE);
            }
            (None, None) => {
                other += prorated.amount;
                missing.push(id);
            }
        }
    }
    missing.sort_unstable();
    missing.dedup();
    Labor {
        amount: if counted { billed - other } else { 0 },
        missing,
    }
}

/// `amount × part / whole`, gerundet
pub fn part_of(amount: i64, part: i64, whole: i64) -> i64 {
    round_div(i128::from(amount) * i128::from(part), i128::from(whole))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::{Key, Prorated};

    fn total(amounts: &[(i32, i64)]) -> Total {
        Total {
            position_id: 1,
            key: Key::Area,
            cost: amounts.iter().map(|(_, amount)| amount).sum(),
            prorated: amounts
                .iter()
                .map(|(cost_id, amount)| Prorated {
                    cost_id: *cost_id,
                    days: 1,
                    service_days: 1,
                    amount: *amount,
                })
                .collect(),
            quantity: None,
            main_meter: None,
            tenants: 0,
            vacancy: 0,
        }
    }

    #[test]
    fn suggests_by_name_and_cost_type() {
        for (name, cost_type, expected) in [
            ("Hausmeister", None, Kind::Household),
            ("Pflege der Außenanlagen", Some(10), Kind::Household),
            ("Kehrgebühren", Some(12), Kind::Craft),
            ("Wartung Heizung", Some(4), Kind::Craft),
            ("Heizkosten", Some(4), Kind::None),
            // Fahrbahn und Müll zählen nicht, eine Haftpflicht für den Garten auch nicht
            ("Straßenreinigung", Some(8), Kind::None),
            ("Müllabfuhr", Some(8), Kind::None),
            ("Versicherung Garten", Some(13), Kind::None),
            ("Sonstiges", Some(17), Kind::None),
        ] {
            assert_eq!(suggest(name, cost_type), expected, "{name}");
        }
    }

    #[test]
    fn takes_the_labor_of_the_receipts() {
        let total = total(&[(1, 10_000), (2, 5_000)]);
        // Der erste Beleg über 200 € mit 120 € Arbeit zählt zur Hälfte
        let receipt = |id: i32| (id, (id == 1).then_some((12_000, 20_000)));
        let craft = labor(Kind::Craft, None, &total, receipt);
        assert_eq!((craft.amount, craft.missing), (6_000, vec![2]));
        let craft = labor(Kind::Craft, Some(5_000), &total, receipt);
        assert_eq!((craft.amount, craft.missing), (8_500, vec![]));
        assert_eq!(
            labor(Kind::Household, None, &total, receipt).amount,
            11_000,
            "Dienstleistung ohne Angabe zählt ganz"
        );
        assert_eq!(labor(Kind::None, Some(WHOLE), &total, receipt).amount, 0);
        let none = labor(Kind::Craft, None, &total, |id| (id, None));
        assert_eq!((none.amount, none.missing), (0, vec![1, 2]));
    }

    #[test]
    fn single_amounts_without_receipts_use_the_percentage() {
        let mut total = total(&[]);
        total.key = Key::Direct;
        (total.tenants, total.vacancy) = (9_000, 1_000);
        let receipt = |id| (id, None);
        assert_eq!(
            labor(Kind::Craft, Some(2_500), &total, receipt).amount,
            2_500
        );
        assert_eq!(labor(Kind::Craft, None, &total, receipt).amount, 0);
    }
}
