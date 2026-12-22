//! Sammelpositionen: Jeder Beleg einer Position wie Grundbesitzabgaben ist in Beträge für ihre
//! Unterpositionen (Grundsteuer, Abfall, Straßenreinigung …) aufgeteilt. Ohne Datenbank.
//!
//! - Ein Beleg ohne eigene Aufteilung übernimmt die eines anderen Belegs derselben Position
//!   oder einer Rate aus einem gespeicherten Bescheid, wenn die Summe genau gleich ist. Bei
//!   mehreren gilt der zeitlich nächste, bei gleichem Abstand der frühere.
//! - Beträge, die nur im Verhältnis eines Bescheids gerechnet sind, stehen hinter eingetragenen
//!   und denen einer Rate zurück, auch beim eigenen Beleg.
//! - Was zur Summe fehlt, wird nicht umgelegt.
//! - Gerechnet wird in Millionstel Cent.

use std::collections::BTreeMap;

use crate::{
    calc::{Cost, MICRO, cents},
    date::Date,
};

/// Bekannte Aufteilung einer Summe
#[derive(Clone, Debug)]
pub struct Known {
    /// Sammelposition
    pub group: i32,
    /// Summe in Cent
    pub amount: i64,
    /// Beginn der Leistung oder Fälligkeit der Rate
    pub date: Date,
    /// Beleg, zu dem sie gehört; keiner: Rate eines Bescheids
    pub cost_id: Option<i32>,
    /// Bescheid, aus dem sie stammt
    pub notice_id: Option<i32>,
    /// (Unterposition, Millionstel Cent)
    pub shares: Vec<(i32, i128)>,
}

impl Known {
    /// Nur im Verhältnis der Beträge eines Bescheids gerechnet
    pub fn is_estimate(&self) -> bool {
        self.cost_id.is_some() && self.notice_id.is_some()
    }
}

/// Anteil einer Unterposition an einem Beleg der Sammelposition
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// Sammelposition
    pub group_id: i32,
    /// Beleg der Sammelposition
    pub cost_id: i32,
    pub notice_id: Option<i32>,
    /// Unterposition; keine: wird nicht umgelegt
    pub position_id: Option<i32>,
    pub from: Date,
    pub to: Date,
    pub micro: i128,
}

impl Piece {
    /// Der Anteil als Beleg seiner Position, ohne Unterposition der Sammelposition
    pub fn cost(&self) -> Cost {
        Cost {
            id: self.cost_id,
            position_id: self.position_id.unwrap_or(self.group_id),
            micro: self.micro,
            from: self.from,
            to: self.to,
        }
    }
}

#[derive(Debug, Default)]
pub struct Expansion {
    /// Belege für die Rechnung: die der übrigen Positionen und je Unterposition ihr Anteil an
    /// den Belegen der Sammelpositionen (negative Nummern, siehe `pieces`)
    pub costs: Vec<Cost>,
    /// Anteile unter ihrer Nummer in `costs`
    pub pieces: BTreeMap<i32, Piece>,
    /// Anteile ohne Unterposition
    pub unallocated: Vec<Piece>,
    /// Belege von Sammelpositionen ohne Aufteilung
    pub missing: Vec<Cost>,
}

/// `value × part ÷ whole`, kaufmännisch gerundet
fn scale(value: i128, part: i128, whole: i128) -> i128 {
    if whole == 0 {
        return 0;
    }
    let product = value * part;
    let magnitude = (2 * product.abs() + whole.abs()) / (2 * whole.abs());
    if (product < 0) != (whole < 0) {
        -magnitude
    } else {
        magnitude
    }
}

/// Teilt `value` im Verhältnis der Gewichte, kumuliert gerundet: die Teile ergeben genau
/// `value`
pub fn distribute(value: i128, weights: &[i128]) -> Vec<i128> {
    let whole: i128 = weights.iter().sum();
    let mut cumulative = 0;
    let mut previous = 0;
    weights
        .iter()
        .map(|weight| {
            cumulative += weight;
            let upto = scale(value, cumulative, whole);
            let part = upto - previous;
            previous = upto;
            part
        })
        .collect()
}

/// Aufteilung eines Belegs: seine eingetragene, solange sie zu seinem Betrag passt, sonst die
/// nächste über dieselbe Summe, zuletzt eine nur im Verhältnis gerechnete
pub fn find<'a>(cost: &Cost, known: &'a [Known]) -> Option<&'a Known> {
    let amount = cents(cost.micro);
    known
        .iter()
        .filter(|k| k.group == cost.position_id && k.amount == amount)
        .min_by_key(|k| {
            let inside = k.cost_id.is_none() && cost.from <= k.date && k.date <= cost.to;
            let distance = if inside {
                0
            } else {
                cost.from.days_until(k.date).abs()
            };
            (
                k.is_estimate(),
                k.cost_id != Some(cost.id),
                distance,
                k.date > cost.from,
                k.cost_id.is_none(),
            )
        })
}

/// Ersetzt die Belege der Sammelpositionen durch die Anteile ihrer Unterpositionen.
/// `parents`: Sammelposition je Unterposition
pub fn expand(costs: &[Cost], parents: &BTreeMap<i32, i32>, known: &[Known]) -> Expansion {
    let mut expansion = Expansion::default();
    let mut next_id = -1;
    for cost in costs {
        if !parents.values().any(|group| *group == cost.position_id) {
            expansion.costs.push(cost.clone());
            continue;
        }
        let Some(split) = find(cost, known) else {
            expansion.missing.push(cost.clone());
            continue;
        };
        let mut shares: Vec<(i32, i128)> = split
            .shares
            .iter()
            .filter(|(id, micro)| *micro != 0 && parents.get(id) == Some(&cost.position_id))
            .copied()
            .collect();
        let mut rest = cost.micro - shares.iter().map(|(_, micro)| micro).sum::<i128>();
        // Bruchteile eines Cents aus einer Rechnung wie 1699,13*85/365 zum größten Anteil
        if rest.abs() < MICRO
            && let Some((_, largest)) = shares.iter_mut().max_by_key(|(_, micro)| micro.abs())
        {
            *largest += rest;
            rest = 0;
        }
        let piece = |position_id, micro| Piece {
            group_id: cost.position_id,
            cost_id: cost.id,
            notice_id: split.notice_id,
            position_id,
            from: cost.from,
            to: cost.to,
            micro,
        };
        for (position_id, micro) in shares {
            expansion.costs.push(Cost {
                id: next_id,
                position_id,
                micro,
                from: cost.from,
                to: cost.to,
            });
            expansion
                .pieces
                .insert(next_id, piece(Some(position_id), micro));
            next_id -= 1;
        }
        if rest != 0 {
            expansion.unallocated.push(piece(None, rest));
        }
    }
    expansion
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn cost(id: i32, position_id: i32, cents: i64, from: &str, to: &str) -> Cost {
        Cost {
            id,
            position_id,
            micro: i128::from(cents) * MICRO,
            from: date(from),
            to: date(to),
        }
    }

    fn known(cost_id: Option<i32>, day: &str, amount: i64, shares: &[(i32, i64)]) -> Known {
        Known {
            group: 1,
            amount,
            date: date(day),
            cost_id,
            notice_id: None,
            shares: shares
                .iter()
                .map(|(id, cents)| (*id, i128::from(*cents) * MICRO))
                .collect(),
        }
    }

    fn parents() -> BTreeMap<i32, i32> {
        BTreeMap::from([(10, 1), (11, 1), (20, 2)])
    }

    #[test]
    fn splits_a_cost_and_keeps_the_rest() {
        let costs = [
            cost(1, 1, 20_500, "2025-01-01", "2025-03-31"),
            cost(2, 5, 9_999, "2025-01-01", "2025-12-31"),
        ];
        // 20 gehört zu einer anderen Sammelposition und zählt hier nicht
        let own = known(
            Some(1),
            "2025-01-01",
            20_500,
            &[(10, 12_000), (11, 8_000), (20, 300)],
        );
        let expansion = expand(&costs, &parents(), &[own]);
        assert_eq!(expansion.costs.len(), 3);
        assert!(expansion.costs.iter().any(|c| c.id == 2));
        assert_eq!(expansion.pieces[&-1].position_id, Some(10));
        assert_eq!(expansion.pieces[&-1].micro, 12_000 * MICRO);
        assert_eq!(expansion.pieces[&-2].micro, 8_000 * MICRO);
        assert_eq!(expansion.unallocated.len(), 1);
        assert_eq!(expansion.unallocated[0].micro, 500 * MICRO);
        assert!(expansion.missing.is_empty());
    }

    #[test]
    fn takes_over_the_nearest_split_of_the_same_amount() {
        let list = [
            known(Some(1), "2025-01-01", 100, &[(10, 100)]),
            known(Some(5), "2026-01-01", 100, &[(11, 100)]),
            known(Some(6), "2025-07-01", 101, &[(10, 50), (11, 51)]),
            known(None, "2027-02-15", 100, &[(10, 40), (11, 60)]),
        ];
        let of = |cost: &Cost| {
            find(cost, &list).map(|k| k.shares[0].1 / MICRO * 1_000 + i128::from(k.shares[0].0))
        };
        // danach und davor, der nächste gilt
        assert_eq!(
            of(&cost(2, 1, 100, "2025-04-01", "2025-06-30")),
            Some(100_010)
        );
        assert_eq!(
            of(&cost(4, 1, 100, "2025-10-01", "2025-12-31")),
            Some(100_011)
        );
        assert_eq!(
            of(&cost(0, 1, 100, "2024-10-01", "2024-12-31")),
            Some(100_010)
        );
        // die eigene geht vor
        assert_eq!(
            of(&cost(5, 1, 100, "2025-01-01", "2025-03-31")),
            Some(100_011)
        );
        // Rate eines Bescheids, die im Zeitraum fällig ist
        assert_eq!(
            of(&cost(9, 1, 100, "2027-01-01", "2027-03-31")),
            Some(40_010)
        );
        // andere Summe oder andere Position
        assert_eq!(of(&cost(3, 1, 102, "2025-07-01", "2025-09-30")), None);
        assert_eq!(of(&cost(3, 2, 100, "2025-07-01", "2025-09-30")), None);
        // Betrag geändert: die eigene Aufteilung passt nicht mehr
        assert_eq!(
            of(&cost(6, 1, 100, "2025-07-01", "2025-09-30")),
            Some(100_010)
        );
    }

    #[test]
    fn prefers_entered_amounts_to_estimates() {
        let mut estimate = known(Some(2), "2025-04-01", 100, &[(11, 100)]);
        estimate.notice_id = Some(7);
        let entered = known(Some(1), "2025-01-01", 100, &[(10, 100)]);
        let second = cost(2, 1, 100, "2025-04-01", "2025-06-30");
        let list = [estimate, entered];
        assert_eq!(find(&second, &list).unwrap().cost_id, Some(1));
        assert_eq!(find(&second, &list[..1]).unwrap().cost_id, Some(2));
    }

    #[test]
    fn reports_costs_without_a_split() {
        let expansion = expand(
            &[cost(1, 1, 100, "2024-01-01", "2024-03-31")],
            &parents(),
            &[],
        );
        assert_eq!(expansion.missing.len(), 1);
        assert!(expansion.costs.is_empty());
    }

    #[test]
    fn parts_add_up_exactly() {
        // Rechnung mit Bruchteilen eines Cents
        let mut exact = cost(1, 1, 100, "2024-08-01", "2024-12-31");
        exact.micro += 400_000;
        let own = known(Some(1), "2024-08-01", 100, &[(10, 60), (11, 40)]);
        let expansion = expand(std::slice::from_ref(&exact), &parents(), &[own]);
        let sum: i128 = expansion.pieces.values().map(|p| p.micro).sum();
        assert_eq!(sum, exact.micro);
        assert!(expansion.unallocated.is_empty());
        assert_eq!(distribute(100, &[1, 1, 1]).iter().sum::<i128>(), 100);
        assert_eq!(distribute(-100, &[1, 2, 1]), [-25, -50, -25]);
    }
}
