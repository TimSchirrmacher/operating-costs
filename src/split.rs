//! Sammelpositionen: Die Belege einer Position wie Grundbesitzabgaben werden laut Bescheid auf
//! ihre Unterpositionen (Grundsteuer, Abfall, Straßenreinigung …) aufgeteilt, im Verhältnis
//! der Beträge im Bescheid. Ohne Datenbank.
//!
//! - Ein Bescheid gilt ab seinem ersten Tag bis zum nächsten Bescheid derselben Position, vor
//!   dem ersten Bescheid gilt der erste. Raten im neuen Jahr vor dem neuen Bescheid teilen sich
//!   so nach dem alten.
//! - Ein Beleg, dessen Leistungszeitraum über den Beginn eines Bescheids reicht, wird nach
//!   Tagen auf die Bescheide verteilt.
//! - Gerechnet wird in Millionstel Cent und kumuliert gerundet: Die Teile ergeben genau den
//!   Beleg.
//! - Komponenten ohne Unterposition werden nicht umgelegt.

use std::collections::{BTreeMap, BTreeSet};

use crate::{calc::Cost, date::Date};

/// Ein Bescheid mit den Beträgen seiner Komponenten
#[derive(Clone, Debug)]
pub struct Bescheid {
    pub id: i32,
    /// Sammelposition
    pub position_id: i32,
    pub from: Date,
    /// (Unterposition oder keine, Cent)
    pub shares: Vec<(Option<i32>, i64)>,
}

impl Bescheid {
    fn total(&self) -> i64 {
        self.shares.iter().map(|(_, amount)| amount).sum()
    }
}

/// Anteil einer Unterposition an einem Beleg der Sammelposition
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// Beleg der Sammelposition
    pub cost_id: i32,
    pub bescheid_id: i32,
    /// Unterposition; keine: wird nicht umgelegt
    pub position_id: Option<i32>,
    /// Teil des Leistungszeitraums, für den der Bescheid gilt
    pub from: Date,
    pub to: Date,
    pub micro: i128,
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
    /// Belege von Sammelpositionen ohne Bescheid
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
fn distribute(value: i128, weights: &[i128]) -> Vec<i128> {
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

pub fn expand(costs: &[Cost], groups: &BTreeSet<i32>, bescheide: &[Bescheid]) -> Expansion {
    let mut expansion = Expansion::default();
    let mut by_group: BTreeMap<i32, Vec<&Bescheid>> = BTreeMap::new();
    for bescheid in bescheide.iter().filter(|b| b.total() > 0) {
        by_group
            .entry(bescheid.position_id)
            .or_default()
            .push(bescheid);
    }
    for list in by_group.values_mut() {
        list.sort_by_key(|b| (b.from, b.id));
    }
    let mut next_id = -1;
    for cost in costs {
        if !groups.contains(&cost.position_id) {
            expansion.costs.push(cost.clone());
            continue;
        }
        let Some(list) = by_group.get(&cost.position_id) else {
            expansion.missing.push(cost.clone());
            continue;
        };
        // Abschnitte des Leistungszeitraums je geltendem Bescheid
        let mut segments: Vec<(Date, Date, &Bescheid)> = Vec::new();
        let mut start = cost.from;
        while start <= cost.to {
            let current = list
                .iter()
                .rev()
                .find(|b| b.from <= start)
                .unwrap_or(&list[0]);
            let next = list.iter().find(|b| b.from > start).map(|b| b.from);
            let end = next.map_or(cost.to, |next| next.add_days(-1).min(cost.to));
            segments.push((start, end, current));
            start = end.add_days(1);
        }
        let days: Vec<i128> = segments
            .iter()
            .map(|(from, to, _)| i128::from(from.days_until(*to) + 1))
            .collect();
        for ((from, to, bescheid), micro) in segments.iter().zip(distribute(cost.micro, &days)) {
            // Komponenten derselben Unterposition zusammen
            let mut targets: Vec<(Option<i32>, i128)> = Vec::new();
            for (position_id, amount) in &bescheid.shares {
                match targets.iter_mut().find(|(p, _)| p == position_id) {
                    Some((_, sum)) => *sum += i128::from(*amount),
                    None => targets.push((*position_id, i128::from(*amount))),
                }
            }
            let weights: Vec<i128> = targets.iter().map(|(_, amount)| *amount).collect();
            for ((position_id, _), part) in targets.iter().zip(distribute(micro, &weights)) {
                let piece = Piece {
                    cost_id: cost.id,
                    bescheid_id: bescheid.id,
                    position_id: *position_id,
                    from: *from,
                    to: *to,
                    micro: part,
                };
                match position_id {
                    Some(position_id) => {
                        expansion.costs.push(Cost {
                            id: next_id,
                            position_id: *position_id,
                            micro: part,
                            from: *from,
                            to: *to,
                        });
                        expansion.pieces.insert(next_id, piece);
                        next_id -= 1;
                    }
                    None => expansion.unallocated.push(piece),
                }
            }
        }
    }
    expansion
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::MICRO;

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

    fn bescheid(id: i32, from: &str, shares: &[(Option<i32>, i64)]) -> Bescheid {
        Bescheid {
            id,
            position_id: 1,
            from: date(from),
            shares: shares.to_vec(),
        }
    }

    fn sums(expansion: &Expansion) -> BTreeMap<Option<i32>, i128> {
        let mut sums = BTreeMap::new();
        for piece in expansion
            .pieces
            .values()
            .chain(expansion.unallocated.iter())
        {
            *sums.entry(piece.position_id).or_default() += piece.micro;
        }
        sums
    }

    #[test]
    fn splits_installments_by_the_notice() {
        // Jahresbeträge 400 + 300 + 100 + 20; eine Quartalsrate ist ein Viertel davon
        let notice = bescheid(
            7,
            "2025-01-01",
            &[
                (Some(10), 40_000),
                (Some(11), 30_000),
                (Some(12), 6_000),
                (Some(12), 4_000),
                (None, 2_000),
            ],
        );
        let costs = [
            cost(1, 1, 20_500, "2025-01-01", "2025-03-31"),
            cost(2, 5, 9_999, "2025-01-01", "2025-12-31"),
        ];
        let expansion = expand(&costs, &BTreeSet::from([1]), &[notice]);
        // Fremde Position bleibt, die Rate wird zu drei Anteilen
        assert_eq!(expansion.costs.len(), 4);
        assert!(
            expansion
                .costs
                .iter()
                .any(|c| c.id == 2 && c.position_id == 5)
        );
        let sums = sums(&expansion);
        assert_eq!(sums[&Some(10)], 10_000 * MICRO);
        assert_eq!(sums[&Some(11)], 7_500 * MICRO);
        assert_eq!(sums[&Some(12)], 2_500 * MICRO);
        assert_eq!(sums[&None], 500 * MICRO);
        assert!(expansion.missing.is_empty());
        let piece = &expansion.pieces[&-1];
        assert_eq!(
            (piece.cost_id, piece.bescheid_id, piece.position_id),
            (1, 7, Some(10))
        );
        assert_eq!(
            (piece.from, piece.to),
            (date("2025-01-01"), date("2025-03-31"))
        );
    }

    #[test]
    fn parts_add_up_exactly() {
        let notice = bescheid(
            1,
            "2024-08-01",
            &[(Some(10), 1), (Some(11), 1), (Some(12), 1)],
        );
        let expansion = expand(
            &[cost(1, 1, 100, "2024-08-01", "2024-12-31")],
            &BTreeSet::from([1]),
            &[notice],
        );
        let parts: Vec<i128> = expansion.pieces.values().map(|p| p.micro).collect();
        assert_eq!(parts.iter().sum::<i128>(), 100 * MICRO);
        assert!(parts.iter().all(|p| (33 * MICRO..=34 * MICRO).contains(p)));
    }

    #[test]
    fn a_notice_applies_until_the_next_one() {
        let old = bescheid(1, "2024-08-01", &[(Some(10), 1_000), (Some(11), 1_000)]);
        let new = bescheid(2, "2025-01-01", &[(Some(10), 3_000), (Some(11), 1_000)]);
        let costs = [
            // vor dem ersten Bescheid: der erste
            cost(1, 1, 1_000, "2024-04-01", "2024-06-30"),
            // über den Jahreswechsel: nach Tagen auf beide Bescheide
            cost(2, 1, 9_200, "2024-12-01", "2025-01-31"),
            // nach dem letzten: der letzte
            cost(3, 1, 4_000, "2026-01-01", "2026-03-31"),
        ];
        let expansion = expand(&costs, &BTreeSet::from([1]), &[new, old]);
        let of = |cost_id: i32| -> Vec<(i32, Option<i32>, i128)> {
            let mut pieces: Vec<_> = expansion
                .pieces
                .values()
                .filter(|p| p.cost_id == cost_id)
                .map(|p| (p.bescheid_id, p.position_id, p.micro / MICRO))
                .collect();
            pieces.sort();
            pieces
        };
        assert_eq!(of(1), vec![(1, Some(10), 500), (1, Some(11), 500)]);
        // 31 Tage Dezember nach dem alten (1:1), 31 Tage Januar nach dem neuen (3:1)
        assert_eq!(
            of(2),
            vec![
                (1, Some(10), 2_300),
                (1, Some(11), 2_300),
                (2, Some(10), 3_450),
                (2, Some(11), 1_150)
            ]
        );
        assert_eq!(of(3), vec![(2, Some(10), 3_000), (2, Some(11), 1_000)]);
        let december = expansion
            .pieces
            .values()
            .find(|p| p.cost_id == 2 && p.bescheid_id == 1)
            .unwrap();
        assert_eq!(
            (december.from, december.to),
            (date("2024-12-01"), date("2024-12-31"))
        );
    }

    #[test]
    fn reports_groups_without_a_notice() {
        let empty = bescheid(1, "2024-01-01", &[(Some(10), 0)]);
        let expansion = expand(
            &[cost(1, 1, 100, "2024-01-01", "2024-03-31")],
            &BTreeSet::from([1]),
            &[empty],
        );
        assert_eq!(expansion.missing.len(), 1);
        assert!(expansion.costs.is_empty());
    }
}
