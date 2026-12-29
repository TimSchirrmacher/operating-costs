//! Vergleich der Kostenpositionen mit der vorigen Abrechnung des Objekts

use std::collections::BTreeMap;

use tokio_postgres::GenericClient;

use crate::{
    calc::{Outcome, round_div},
    model,
    statement::View,
    web::AppError,
};

/// Ab dieser Änderung in Cent und Prozent ist eine Position auffällig
pub const NOTABLE_AMOUNT: i64 = 5_000;
pub const NOTABLE_PERCENT: i64 = 20;

/// Kosten der vorigen Abrechnung, auf die Länge der neuen umgerechnet
pub struct Previous {
    pub id: i32,
    pub period: String,
    /// Tage der vorigen Abrechnung, wenn umgerechnet wurde
    pub scaled_from: Option<i64>,
    costs: BTreeMap<i32, i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub difference: i64,
    /// Ohne Kosten im Vorjahr keine
    pub percent: Option<i64>,
    pub notable: bool,
}

pub fn change(now: i64, before: i64) -> Change {
    let difference = now - before;
    let percent = (before != 0).then(|| {
        round_div(
            i128::from(difference) * 100,
            i128::from(before.unsigned_abs()),
        )
    });
    Change {
        difference,
        percent,
        notable: difference.abs() >= NOTABLE_AMOUNT
            && percent.is_none_or(|percent| percent.abs() >= NOTABLE_PERCENT),
    }
}

impl Previous {
    /// Die letzte Abrechnung des Objekts, die vor dieser endet
    pub async fn load(db: &impl GenericClient, view: &View) -> Result<Option<Self>, AppError> {
        let statement = &view.statement;
        let Some(previous) = model::statements(db, Some(statement.property_id))
            .await?
            .into_iter()
            .find(|other| other.to < statement.from)
        else {
            return Ok(None);
        };
        let previous = View::load(db, previous.id).await?;
        Ok(Some(Self::new(
            previous.statement.id,
            previous.statement.period(),
            &previous.outcome,
            view.outcome.days,
        )))
    }

    fn new(id: i32, period: String, outcome: &Outcome, days: i64) -> Self {
        // Ein Schalttag macht noch keinen anderen Zeitraum
        let scaled = (outcome.days - days).abs() > 1 && outcome.days > 0;
        Self {
            id,
            period,
            scaled_from: scaled.then_some(outcome.days),
            costs: outcome
                .totals
                .iter()
                .map(|total| {
                    let cost = total.billed();
                    let cost = if scaled {
                        round_div(
                            i128::from(cost) * i128::from(days),
                            i128::from(outcome.days),
                        )
                    } else {
                        cost
                    };
                    (total.position_id, cost)
                })
                .collect(),
        }
    }

    pub fn cost(&self, position_id: i32) -> i64 {
        self.costs.get(&position_id).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::{Key, Total};

    #[test]
    fn marks_only_large_changes() {
        let cases = [
            (10_000, 10_000, 0, Some(0), false),
            (12_000, 10_000, 2_000, Some(20), false),
            (30_000, 25_000, 5_000, Some(20), true),
            (105_000, 100_000, 5_000, Some(5), false),
            (0, 8_000, -8_000, Some(-100), true),
            (8_000, 0, 8_000, None, true),
        ];
        for (now, before, difference, percent, notable) in cases {
            let expected = Change {
                difference,
                percent,
                notable,
            };
            assert_eq!(change(now, before), expected, "{before} → {now}");
        }
    }

    #[test]
    fn converts_a_shorter_period() {
        let outcome = |days| Outcome {
            days,
            totals: vec![Total {
                position_id: 7,
                key: Key::Area,
                cost: 36_600,
                prorated: Vec::new(),
                quantity: None,
                main_meter: None,
                tenants: 36_600,
                vacancy: 0,
            }],
            ..Outcome::default()
        };
        let year = Previous::new(1, String::new(), &outcome(366), 365);
        assert_eq!((year.cost(7), year.scaled_from), (36_600, None));
        let half = Previous::new(1, String::new(), &outcome(183), 366);
        assert_eq!((half.cost(7), half.scaled_from), (73_200, Some(183)));
        assert_eq!(half.cost(8), 0);
    }
}
