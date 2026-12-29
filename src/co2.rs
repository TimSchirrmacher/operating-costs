//! Aufteilung der CO₂-Kosten zwischen Vermieter und Mietern nach dem
//! Kohlendioxidkostenaufteilungsgesetz (CO2KostAufG), für Objekte, in denen über Gas oder Öl
//! abgerechnet wird. Bei Wohngebäuden bestimmt der Ausstoß je m² und Jahr die Stufe (§ 5), sonst
//! zahlt jede Seite die Hälfte (§ 8). Den Anteil des Vermieters bekommen die Mieter im Verhältnis
//! ihrer Heizkosten gutgeschrieben.
//!
//! Beträge in Cent, Mengen und Flächen in Hundertsteln.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tokio_postgres::GenericClient;

use crate::{
    calc::{Outcome, round_div},
    date::Date,
    formula, labor,
    model::PositionRow,
    web::AppError,
};

/// Das Gesetz gilt für Abrechnungszeiträume, die ab hier beginnen (§ 11)
pub const FIRST_YEAR: i32 = 2023;

/// Ab so vielen kg CO₂ je m² und Jahr trägt der Vermieter so viel Prozent (Anlage zu § 5)
const TIERS: [(i64, i64); 10] = [
    (0, 0),
    (12, 10),
    (17, 20),
    (22, 30),
    (27, 40),
    (32, 50),
    (37, 60),
    (42, 70),
    (47, 80),
    (52, 95),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restriction {
    None,
    /// Für das Gebäude oder die Heizung: halber Anteil des Vermieters
    One,
    /// Für beide: keine Aufteilung
    Both,
}

impl Restriction {
    pub const ALL: [Self; 3] = [Self::None, Self::One, Self::Both];

    pub fn code(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::One => "one",
            Self::Both => "both",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == code)
    }
}

/// Einstellung des Objekts, nur bei Gas oder Öl
#[derive(Clone, Debug)]
pub struct Settings {
    /// "gas" oder "oil"
    pub fuel: String,
    pub residential: bool,
    pub restriction: Restriction,
    /// Kostenposition der Heizkosten
    pub position_id: Option<i32>,
}

impl Settings {
    pub fn fuel_label(&self) -> &'static str {
        if self.fuel == "oil" {
            "Heizöl"
        } else {
            "Erdgas"
        }
    }

    /// Heizkosten: die gewählte Position, sonst die erste, die nach Heizung aussieht
    pub fn position<'a>(&self, positions: &'a [PositionRow]) -> Option<&'a PositionRow> {
        self.position_id
            .and_then(|id| positions.iter().find(|p| p.id == id))
            .or_else(|| {
                positions
                    .iter()
                    .find(|p| matches!(p.cost_type, Some(4 | 6)))
            })
    }
}

pub async fn settings(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<Option<Settings>, AppError> {
    Ok(db
        .query_opt(
            "SELECT fuel, residential, restriction, position_id
             FROM operating_costs.co2_settings WHERE property_id = $1",
            &[&property_id],
        )
        .await?
        .map(|row| Settings {
            fuel: row.get(0),
            residential: row.get(1),
            restriction: Restriction::parse(row.get(2)).unwrap_or(Restriction::None),
            position_id: row.get(3),
        }))
}

/// Eingaben einer Abrechnung, als Text wie im Formular
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Input {
    /// "" noch offen, "ja" hier aufteilen, "messdienst" schon in der Heizkostenabrechnung
    pub stand: String,
    /// kg CO₂ laut Rechnungen des Lieferanten
    pub emissionen: String,
    /// CO₂-Kosten in € laut Rechnungen
    pub kosten: String,
    /// Beheizte Wohnfläche in m², leer: Einheiten der Abrechnung
    pub flaeche: String,
}

/// Anteil eines Abschnitts an den CO₂-Kosten
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Share {
    pub cost: i64,
    /// Davon trägt der Vermieter
    pub landlord: i64,
}

#[derive(Clone, Debug)]
pub struct Allocation {
    pub emissions: i64,
    pub cost: i64,
    pub area: i64,
    /// kg CO₂ je m² im Zeitraum, in Zehnteln wie im Gesetz gerundet
    pub specific: i64,
    /// Stufe in kg je m² und Jahr, nur bei Wohngebäuden
    pub tier: Option<(i64, Option<i64>)>,
    /// Zeitraum unter einem Jahr: Die Stufen sind im Verhältnis gekürzt
    pub shortened: bool,
    /// Anteil des Vermieters in Hundertstel Prozent, nach einer Beschränkung
    pub rate: i64,
    pub restriction: Restriction,
    pub landlord: i64,
    pub position_id: i32,
    /// Je Mietverhältnis
    pub shares: BTreeMap<i32, Share>,
}

impl Allocation {
    /// Was die Mieter zusammen weniger zahlen
    pub fn deducted(&self) -> i64 {
        self.shares.values().map(|share| share.landlord).sum()
    }
}

/// Stufe für den Ausstoß in Zehntel kg je m². `days`: Tage eines Zeitraums unter einem Jahr, die
/// Grenzen gelten dann anteilig.
fn tier(specific: i64, days: Option<i64>) -> usize {
    let (days, year) = days.map_or((1, 1), |days| (days, 365));
    TIERS
        .iter()
        .rposition(|(from, _)| specific * year >= from * 10 * days)
        .unwrap_or(0)
}

/// Teilt die CO₂-Kosten auf. `area` ist die Fläche der Einheiten der Abrechnung. Meldungen, wenn
/// Angaben fehlen.
pub fn allocate(
    settings: &Settings,
    input: &Input,
    positions: &[PositionRow],
    outcome: &Outcome,
    (from, to): (Date, Date),
    area: i64,
) -> Result<Allocation, Vec<String>> {
    let mut errors = Vec::new();
    let mut value = |text: &str, label: &str| match formula::evaluate(text) {
        Ok(Some(value)) if value >= 0 => Some(value),
        Ok(Some(_)) => {
            errors.push(format!("CO₂-Kosten: {label} dürfen nicht negativ sein."));
            None
        }
        Ok(None) => None,
        Err(message) => {
            errors.push(format!("CO₂-Kosten: {label}: {message}"));
            None
        }
    };
    let emissions = value(&input.emissionen, "Emissionen");
    let cost = value(&input.kosten, "Kosten");
    let area = value(&input.flaeche, "Wohnfläche").unwrap_or(area);
    if errors.is_empty() {
        if cost.is_none() || (settings.residential && emissions.is_none()) {
            errors.push(
                "CO₂-Kosten: Emissionen in kg und Kosten in € fehlen. Beides steht auf der \
                 Rechnung des Lieferanten."
                    .into(),
            );
        }
        if settings.residential && area == 0 {
            errors.push("CO₂-Kosten: Die Wohnfläche fehlt.".into());
        }
    }
    let heating = settings.position(positions);
    let total = heating
        .and_then(|position| outcome.total(position.id))
        .filter(|total| total.billed() > 0);
    if total.is_none() {
        errors.push(match heating {
            Some(position) => format!(
                "CO₂-Kosten: Bei {} stehen noch keine Kosten, nach denen sie verteilt werden.",
                position.name
            ),
            None => {
                "CO₂-Kosten: Bitte beim Objekt die Kostenposition der Heizkosten wählen.".to_owned()
            }
        });
    }
    let (Some(total), Some(cost), true) = (total, cost, errors.is_empty()) else {
        return Err(errors);
    };
    let emissions = emissions.unwrap_or(0);
    let shortened = from.add_months(12) > to.add_days(1);
    let specific = if area > 0 {
        round_div(i128::from(emissions) * 10, i128::from(area))
    } else {
        0
    };
    let (step, rate) = if settings.residential {
        let index = tier(specific, shortened.then_some(outcome.days));
        let next = TIERS.get(index + 1).map(|(from, _)| *from);
        (Some((TIERS[index].0, next)), TIERS[index].1 * 100)
    } else {
        (None, labor::WHOLE / 2)
    };
    let rate = match settings.restriction {
        Restriction::None => rate,
        Restriction::One => rate / 2,
        Restriction::Both => 0,
    };
    let billed = total.billed();
    let landlord = labor::part_of(cost, rate, labor::WHOLE);
    let shares = outcome
        .parts
        .iter()
        .filter_map(|part| {
            let share = part.line(total.position_id)?.share;
            Some((
                part.contract_id?,
                Share {
                    cost: labor::part_of(cost, share, billed),
                    landlord: labor::part_of(landlord, share, billed),
                },
            ))
        })
        .collect();
    Ok(Allocation {
        emissions,
        cost,
        area,
        specific,
        tier: step,
        shortened,
        rate,
        restriction: settings.restriction,
        landlord,
        position_id: total.position_id,
        shares,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_tier_of_the_law() {
        for (specific, percent) in [
            (0, 0),
            (119, 0),
            (120, 10),
            (169, 10),
            (170, 20),
            (269, 30),
            (270, 40),
            (321, 50),
            (370, 60),
            (420, 70),
            (519, 80),
            (520, 95),
            (900, 95),
        ] {
            assert_eq!(TIERS[tier(specific, None)].1, percent, "{specific}");
        }
    }

    #[test]
    fn short_periods_shorten_the_tiers() {
        // Halbes Jahr mit 181 Tagen: aus 12 kg werden 5,95 kg
        assert_eq!(TIERS[tier(59, Some(181))].1, 0);
        assert_eq!(TIERS[tier(60, Some(181))].1, 10);
        assert_eq!(TIERS[tier(258, Some(181))].1, 95);
    }
}
