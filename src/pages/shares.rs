//! Aufteilung eines Belegs auf die Unterpositionen seiner Sammelposition: auf der Seite des
//! Belegs und nach dem Speichern eines Bescheids. Regeln in src/split.rs.

use axum::{
    Form,
    extract::{Path, State},
};
use tokio_postgres::GenericClient;

use super::{BASE, Fields, costs::cost_row, field, redirect_with};
use crate::{
    calc::MICRO,
    format::{amount_input, euro},
    formula,
    model::{self, CostRow, PositionRow, SplitRow},
    split::{self, Known},
    web::{AppError, PageResult, Shared},
};

/// Woher die Aufteilung eines Belegs stammt
pub fn describe(cost: &CostRow, found: &Known, costs: &[CostRow], notices: &[SplitRow]) -> String {
    let notice = notices.iter().find(|n| Some(n.id) == found.notice_id);
    match (found.cost_id, notice) {
        (Some(id), Some(notice)) if id == cost.id => {
            format!("im Verhältnis der Beträge in {}", notice.name())
        }
        (Some(id), None) if id == cost.id => "eigene Aufteilung".into(),
        (Some(id), _) => costs.iter().find(|c| c.id == id).map_or_else(
            || "wie ein anderer Beleg über dieselbe Summe".into(),
            |c| format!("wie der Beleg {} – {} über dieselbe Summe", c.from, c.to),
        ),
        (None, Some(notice)) if notice.content.columns.iter().any(|c| c.due.is_some()) => {
            format!("laut {}, Rate fällig am {}", notice.name(), found.date)
        }
        (None, Some(notice)) => format!("laut {}", notice.name()),
        (None, None) => String::new(),
    }
}

/// Der Bescheid, der zu Beginn eines Belegs gilt; vor dem ersten der erste
pub fn notice_for<'a>(cost: &CostRow, notices: &'a [SplitRow]) -> Option<&'a SplitRow> {
    let list = || {
        notices
            .iter()
            .filter(|n| n.confirmed && n.position_id == cost.position_id)
    };
    list()
        .filter(|n| n.from <= cost.from)
        .max_by_key(|n| (n.from, n.id))
        .or_else(|| list().min_by_key(|n| (n.from, n.id)))
}

/// Der Bescheid, nach dem ein Beleg neu zu teilen ist: Seine Schätzung stammt aus einem früheren
/// als dem, der zu seinem Beginn gilt. Er kam erst nach der Schätzung dazu.
fn newer_notice<'a>(
    cost: &CostRow,
    found: &Known,
    notices: &'a [SplitRow],
) -> Option<&'a SplitRow> {
    let current = notices
        .iter()
        .find(|n| found.is_estimate() && Some(n.id) == found.notice_id)?;
    notice_for(cost, notices).filter(|n| n.from > current.from && n.covers(cost.from))
}

/// Teilt einen Beleg im Verhältnis der Beträge eines Bescheids, in Cent. Maßgeblich ist die
/// Rate, die der Leistung zeitlich am nächsten liegt.
pub fn proportional(cost: &CostRow, notice: &SplitRow) -> Vec<(i32, i64)> {
    let column = (0..notice.content.columns.len())
        .filter(|c| notice.content.columns[*c].total > 0)
        .min_by_key(|c| cost.from.days_until(notice.due(*c)).abs());
    let Some(column) = column else {
        return Vec::new();
    };
    let total = notice.content.columns[column].total;
    let mut weights: Vec<(Option<i32>, i64)> = Vec::new();
    for row in &notice.content.rows {
        let id = row.position_id();
        match weights.iter_mut().find(|(p, _)| *p == id) {
            Some((_, sum)) => *sum += row.amount(column),
            None => weights.push((id, row.amount(column))),
        }
    }
    // Was der Rate fehlt, fehlt anteilig auch hier
    let known: i64 = weights.iter().map(|(_, amount)| amount).sum();
    weights.push((None, (total - known).max(0)));
    let parts = split::distribute(
        i128::from(cost.amount),
        &weights
            .iter()
            .map(|(_, amount)| i128::from(*amount))
            .collect::<Vec<_>>(),
    );
    weights
        .iter()
        .zip(parts)
        .filter_map(|((id, _), part)| Some(((*id)?, i64::try_from(part).ok()?)))
        .collect()
}

#[derive(Default)]
pub struct Applied {
    /// Belege über die Summe einer Rate
    pub matching: usize,
    /// Belege, die im Verhältnis der Beträge eine eigene Aufteilung bekommen haben
    pub proportional: usize,
}

/// Wendet einen gespeicherten Bescheid an: Belege über die Summe einer Rate übernehmen sie von
/// selbst. Übrige Belege, für die er gilt, bekommen eine eigene im Verhältnis der Beträge, auch
/// wenn sie bisher nach einem anderen Bescheid geschätzt waren. Die schon nach ihm aufgeteilten
/// rechnet er neu, nach dem Bescheid, der jetzt für sie gilt.
pub async fn apply(
    db: &impl GenericClient,
    property_id: i32,
    notice_id: i32,
) -> Result<Applied, AppError> {
    let earlier: Vec<i32> = db
        .query(
            "DELETE FROM operating_costs.cost_splits WHERE split_id = $1 RETURNING cost_id",
            &[&notice_id],
        )
        .await?
        .iter()
        .map(|row| row.get(0))
        .collect();
    let notices = model::splits(db, property_id).await?;
    let known = model::known_splits(db, property_id, &notices).await?;
    let mut applied = Applied::default();
    let Some(position_id) = notices
        .iter()
        .find(|n| n.id == notice_id)
        .map(|n| n.position_id)
    else {
        return Ok(applied);
    };
    for cost in model::costs(db, property_id)
        .await?
        .iter()
        .filter(|c| c.position_id == position_id)
    {
        let found = split::find(&cost.calc(), &known);
        if let Some(found) = found.filter(|k| !k.is_estimate()) {
            applied.matching +=
                usize::from(found.cost_id.is_none() && found.notice_id == Some(notice_id));
            continue;
        }
        let Some(notice) = notice_for(cost, &notices) else {
            continue;
        };
        if (notice.id == notice_id && notice.covers(cost.from)) || earlier.contains(&cost.id) {
            let shares = in_micro(&proportional(cost, notice));
            model::save_cost_split(db, cost.id, Some(notice.id), &shares).await?;
            applied.proportional += 1;
        }
    }
    Ok(applied)
}

/// Beim Start: teilt Belege neu, deren Schätzung aus einem überholten Bescheid stammt
pub async fn refresh(state: &Shared) -> Result<(), AppError> {
    let mut db = state.db().await?;
    let tx = db.transaction().await?;
    let properties = tx
        .query(
            "SELECT DISTINCT p.property_id FROM operating_costs.splits s
             JOIN operating_costs.positions p ON p.id = s.position_id WHERE s.confirmed",
            &[],
        )
        .await?;
    for row in &properties {
        let property_id: i32 = row.get(0);
        let notices = model::splits(&*tx, property_id).await?;
        let known = model::known_splits(&*tx, property_id, &notices).await?;
        for cost in &model::costs(&*tx, property_id).await? {
            if let Some(found) = split::find(&cost.calc(), &known)
                && let Some(notice) = newer_notice(cost, found, &notices)
            {
                let shares = in_micro(&proportional(cost, notice));
                model::save_cost_split(&*tx, cost.id, Some(notice.id), &shares).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Bescheide aus einer Datei: teilt die Belege ohne geprüfte Aufteilung nach dem Bescheid auf,
/// der zu ihrem Beginn gilt, vor dem ersten nach dem ersten
pub async fn apply_all(
    db: &impl GenericClient,
    property_id: i32,
    notice_ids: &[i32],
) -> Result<(), AppError> {
    let notices = model::splits(db, property_id).await?;
    let known = model::known_splits(db, property_id, &notices).await?;
    for cost in &model::costs(db, property_id).await? {
        if let Some(notice) = notice_for(cost, &notices)
            && notice_ids.contains(&notice.id)
            && split::find(&cost.calc(), &known).is_none_or(Known::is_estimate)
        {
            let shares = in_micro(&proportional(cost, notice));
            model::save_cost_split(db, cost.id, Some(notice.id), &shares).await?;
        }
    }
    Ok(())
}

fn in_micro(shares: &[(i32, i64)]) -> Vec<(i32, i128)> {
    shares
        .iter()
        .map(|(id, cents)| (*id, i128::from(*cents) * MICRO))
        .collect()
}

pub struct ShareInput {
    pub position_id: i32,
    pub name: String,
    pub amount: String,
}

/// Abschnitt „Aufteilung“ auf der Seite eines Belegs
pub struct Panel {
    pub cost_id: i32,
    pub group_id: i32,
    pub group: String,
    pub rows: Vec<ShareInput>,
    pub amount: String,
    /// Nicht umgelegter Rest, leer ohne
    pub rest: String,
    /// Woher die Beträge stammen
    pub source: String,
    /// "ok": gilt, "late": Vorschlag oder noch nichts
    pub state: &'static str,
    /// Bescheid, aus dem sie stammen: (Nummer, Name)
    pub notice: Option<(i32, String)>,
    /// Eigene Aufteilung, lässt sich entfernen
    pub own: bool,
}

/// `None`, wenn der Beleg nicht zu einer Sammelposition gehört
pub async fn panel(
    db: &impl GenericClient,
    property_id: i32,
    cost: &CostRow,
    positions: &[PositionRow],
) -> Result<Option<Panel>, AppError> {
    let children: Vec<&PositionRow> = positions
        .iter()
        .filter(|p| p.parent_id == Some(cost.position_id))
        .collect();
    let Some(group) = positions
        .iter()
        .find(|p| p.id == cost.position_id)
        .filter(|_| !children.is_empty())
    else {
        return Ok(None);
    };
    let notices = model::splits(db, property_id).await?;
    let known = model::known_splits(db, property_id, &notices).await?;
    let costs = model::costs(db, property_id).await?;
    let (shares, source, state, notice_id, own) = match split::find(&cost.calc(), &known) {
        Some(found) => (
            whole_cents(cost.amount, &found.shares),
            describe(cost, found, &costs, &notices),
            "ok",
            found.notice_id,
            found.cost_id == Some(cost.id),
        ),
        None => match notice_for(cost, &notices) {
            Some(notice) => (
                proportional(cost, notice),
                format!(
                    "Vorschlag im Verhältnis der Beträge in {}, noch nicht gespeichert",
                    notice.name()
                ),
                "late",
                Some(notice.id),
                false,
            ),
            None => (
                Vec::new(),
                "noch nicht aufgeteilt".to_owned(),
                "late",
                None,
                false,
            ),
        },
    };
    let mut sum = 0;
    let rows = children
        .iter()
        .map(|child| {
            let amount = shares
                .iter()
                .find(|(id, _)| *id == child.id)
                .map_or(0, |(_, amount)| *amount);
            sum += amount;
            ShareInput {
                position_id: child.id,
                name: child.name.clone(),
                amount: if amount == 0 {
                    String::new()
                } else {
                    amount_input(amount)
                },
            }
        })
        .collect();
    Ok(Some(Panel {
        cost_id: cost.id,
        group_id: group.id,
        group: group.name.clone(),
        rows,
        amount: euro(cost.amount),
        rest: if sum == cost.amount {
            String::new()
        } else {
            euro(cost.amount - sum)
        },
        source,
        state,
        notice: notice_id
            .and_then(|id| notices.iter().find(|n| n.id == id))
            .map(|n| (n.id, n.name().to_owned())),
        own,
    }))
}

/// Beträge in Cent, kumuliert gerundet: Bruchteile aus der Umstellung gehen nicht verloren
fn whole_cents(amount: i64, shares: &[(i32, i128)]) -> Vec<(i32, i64)> {
    let sum: i128 = shares.iter().map(|(_, micro)| micro).sum();
    let weights: Vec<i128> = shares.iter().map(|(_, micro)| *micro).collect();
    // Weniger als ein Cent Rest: die Anteile ergeben den ganzen Beleg
    let whole = i128::from(amount) * MICRO;
    let target = if (whole - sum).abs() < MICRO {
        i128::from(amount)
    } else {
        i128::from(crate::calc::cents(sum))
    };
    shares
        .iter()
        .zip(split::distribute(target, &weights))
        .filter_map(|((id, _), part)| Some((*id, i64::try_from(part).ok()?)))
        .collect()
}

pub async fn save(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let (property_id, cost) = cost_row(&**db, id).await?;
    let back = format!(
        "{BASE}/kosten/{id}?anzeige_von={}&anzeige_bis={}",
        field(&fields, "anzeige_von"),
        field(&fields, "anzeige_bis")
    );
    let tx = db.transaction().await?;
    if field(&fields, "aktion") == "entfernen" {
        tx.execute(
            "DELETE FROM operating_costs.cost_splits WHERE cost_id = $1",
            &[&id],
        )
        .await?;
        tx.commit().await?;
        return Ok(redirect_with(&back, "Eigene Aufteilung entfernt."));
    }
    let positions = model::positions(&*tx, property_id).await?;
    let mut shares = Vec::new();
    for child in positions
        .iter()
        .filter(|p| p.parent_id == Some(cost.position_id))
    {
        match formula::evaluate(field(&fields, &format!("betrag_{}", child.id))) {
            // Gutschriften teilen sich in negative Beträge
            Ok(Some(amount)) if amount.signum() * cost.amount.signum() < 0 => {
                let message = format!(
                    "Nicht gespeichert. {}: Das Vorzeichen passt nicht zum Beleg über {}.",
                    child.name,
                    euro(cost.amount)
                );
                return Ok(redirect_with(&back, &message));
            }
            Ok(amount) => shares.push((child.id, amount.unwrap_or(0))),
            Err(message) => {
                let message = format!("Nicht gespeichert. {}: {message}", child.name);
                return Ok(redirect_with(&back, &message));
            }
        }
    }
    let sum: i64 = shares.iter().map(|(_, amount)| amount).sum();
    let rest = cost.amount - sum;
    if sum == 0 || rest.signum() * cost.amount.signum() < 0 {
        let message = if sum == 0 {
            "Nicht gespeichert. Bitte die Beträge der Unterpositionen eintragen.".to_owned()
        } else {
            format!(
                "Nicht gespeichert. Die Beträge ergeben {}, der Beleg nur {}.",
                euro(sum),
                euro(cost.amount)
            )
        };
        return Ok(redirect_with(&back, &message));
    }
    model::save_cost_split(&*tx, id, None, &in_micro(&shares)).await?;
    // Belege ohne eigene Aufteilung, die sie übernehmen
    let notices = model::splits(&*tx, property_id).await?;
    let known = model::known_splits(&*tx, property_id, &notices).await?;
    let followers = model::costs(&*tx, property_id)
        .await?
        .iter()
        .filter(|c| c.id != id && c.position_id == cost.position_id)
        .filter(|c| split::find(&c.calc(), &known).is_some_and(|k| k.cost_id == Some(id)))
        .count();
    tx.commit().await?;
    let mut notice = "Aufteilung gespeichert.".to_owned();
    if rest != 0 {
        notice.push_str(&format!(" {} werden nicht umgelegt.", euro(rest)));
    }
    if followers > 0 {
        notice.push_str(&format!(
            " Sie gilt auch für {followers} weitere Belege über dieselbe Summe."
        ));
    }
    Ok(redirect_with(&back, &notice))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        date::Date,
        model::{Component, Content, Installment},
    };

    fn notice(
        id: i32,
        from: &str,
        columns: &[(Option<&str>, i64)],
        rows: &[(&str, &[i64])],
    ) -> SplitRow {
        SplitRow {
            id,
            position_id: 1,
            title: String::new(),
            from: Date::parse(from).unwrap(),
            to: None,
            total: None,
            file: String::new(),
            file_name: String::new(),
            preview: String::new(),
            recognized: String::new(),
            content: Content {
                columns: columns
                    .iter()
                    .map(|(due, total)| Installment {
                        due: due.map(str::to_owned),
                        total: *total,
                    })
                    .collect(),
                rows: rows
                    .iter()
                    .map(|(target, amounts)| Component {
                        label: String::new(),
                        amounts: amounts.to_vec(),
                        target: (*target).to_owned(),
                    })
                    .collect(),
            },
            confirmed: true,
            scanning: false,
            scan_note: String::new(),
        }
    }

    fn cost(from: &str, amount: i64) -> CostRow {
        let from = Date::parse(from).unwrap();
        CostRow {
            id: 1,
            position_id: 1,
            amount,
            formula: String::new(),
            from,
            to: from.add_months(3).add_days(-1),
            note: String::new(),
            transaction_id: None,
            transaction_part: 0,
            labor: None,
        }
    }

    #[test]
    fn splits_in_proportion_to_the_nearest_installment() {
        // Jahresbeträge: eine Quartalsrate ist ein Viertel, die Mahngebühr bleibt übrig
        let yearly = notice(
            1,
            "2025-01-01",
            &[(None, 82_000)],
            &[
                ("p10", &[40_000]),
                ("p11", &[30_000]),
                ("p10", &[10_000]),
                ("", &[2_000]),
            ],
        );
        assert_eq!(
            proportional(&cost("2025-04-01", 20_500), &yearly),
            [(10, 12_500), (11, 7_500)]
        );
        let rates = notice(
            2,
            "2025-01-01",
            &[(Some("2025-02-15"), 100), (Some("2025-08-15"), 200)],
            &[("p10", &[100, 50]), ("p11", &[0, 150])],
        );
        assert_eq!(
            proportional(&cost("2025-07-01", 400), &rates),
            [(10, 100), (11, 300)]
        );
        let list = [yearly, rates, notice(3, "2026-01-01", &[], &[])];
        let id = |from: &str| notice_for(&cost(from, 1), &list).map(|n| n.id);
        assert_eq!(id("2024-01-01"), Some(1));
        assert_eq!(id("2025-06-01"), Some(2));
        assert_eq!(id("2026-06-01"), Some(3));
    }

    #[test]
    fn moves_estimates_to_a_notice_added_later() {
        let list = [
            notice(1, "2025-01-01", &[(None, 100)], &[("p10", &[100])]),
            notice(2, "2026-01-01", &[(None, 100)], &[("p11", &[100])]),
        ];
        let estimate = |notice_id| Known {
            group: 1,
            amount: 66_371,
            date: Date::parse("2026-10-01").unwrap(),
            cost_id: Some(1),
            notice_id,
            shares: Vec::new(),
        };
        let newer = |from: &str, notice_id, list: &[SplitRow]| {
            newer_notice(&cost(from, 66_371), &estimate(notice_id), list).map(|n| n.id)
        };
        assert_eq!(newer("2026-10-01", Some(1), &list), Some(2));
        assert_eq!(newer("2026-10-01", Some(1), &list[..1]), None);
        // schon nach dem richtigen, im früheren Zeitraum oder von Hand eingetragen
        assert_eq!(newer("2026-10-01", Some(2), &list), None);
        assert_eq!(newer("2025-10-01", Some(1), &list), None);
        assert_eq!(newer("2026-10-01", None, &list), None);
    }

    #[test]
    fn rounds_to_whole_cents() {
        let third = 100 * MICRO / 3;
        assert_eq!(
            whole_cents(100, &[(1, third), (2, third), (3, third)])
                .iter()
                .map(|(_, cents)| cents)
                .sum::<i64>(),
            100
        );
        assert_eq!(whole_cents(100, &[(1, 60 * MICRO)]), [(1, 60)]);
    }
}
