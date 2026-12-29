//! Legt in `operating_costs.cost_parts` ab, wohin jeder Beleg zählt. Andere Services lesen
//! dort das Ergebnis, statt die Regeln aus src/split.rs nachzubauen.

use axum::{
    extract::{Request, State},
    http::Method,
    middleware::Next,
    response::Response,
};

use crate::{
    model::{self, CostRow, PositionRow},
    split::{self, Known},
    web::{AppError, Shared},
};

/// (Beleg, Position, Cent); ohne Position: wird nicht umgelegt
type Part = (i32, Option<i32>, i64);

/// Teile aller Belege eines Objekts, je Beleg zusammen genau sein Betrag
fn parts(costs: &[CostRow], positions: &[PositionRow], known: &[Known]) -> Vec<Part> {
    let parents = model::parents(positions);
    let mut parts = Vec::new();
    for cost in costs {
        let expansion = split::expand(&[cost.calc()], &parents, known);
        let shares: Vec<(Option<i32>, i128)> = expansion
            .pieces
            .values()
            .chain(&expansion.unallocated)
            .map(|piece| (piece.position_id, piece.micro))
            .collect();
        if shares.is_empty() {
            parts.push((cost.id, Some(cost.position_id), cost.amount));
            continue;
        }
        let weights: Vec<i128> = shares.iter().map(|(_, micro)| *micro).collect();
        for ((position_id, _), cents) in shares
            .iter()
            .zip(split::distribute(i128::from(cost.amount), &weights))
        {
            parts.push((cost.id, *position_id, i64::try_from(cents).unwrap_or(0)));
        }
    }
    parts
}

async fn try_publish(state: &Shared) -> Result<(), AppError> {
    let mut db = state.db().await?;
    let tx = db.transaction().await?;
    tx.batch_execute("LOCK TABLE operating_costs.cost_parts IN SHARE ROW EXCLUSIVE MODE")
        .await?;
    let mut new: Vec<Part> = Vec::new();
    for row in &tx
        .query(
            "SELECT DISTINCT property_id FROM operating_costs.positions",
            &[],
        )
        .await?
    {
        let property_id: i32 = row.get(0);
        let notices = model::splits(&*tx, property_id).await?;
        new.extend(parts(
            &model::costs(&*tx, property_id).await?,
            &model::positions(&*tx, property_id).await?,
            &model::known_splits(&*tx, property_id, &notices).await?,
        ));
    }
    new.sort_unstable();
    let mut old: Vec<Part> = tx
        .query(
            "SELECT cost_id, position_id, round(amount * 100)::bigint
             FROM operating_costs.cost_parts",
            &[],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect();
    old.sort_unstable();
    if new != old {
        tx.batch_execute("DELETE FROM operating_costs.cost_parts")
            .await?;
        let costs: Vec<i32> = new.iter().map(|part| part.0).collect();
        let positions: Vec<Option<i32>> = new.iter().map(|part| part.1).collect();
        let cents: Vec<i64> = new.iter().map(|part| part.2).collect();
        tx.execute(
            "INSERT INTO operating_costs.cost_parts (cost_id, position_id, amount)
             SELECT cost_id, position_id, round(cents / 100.0, 2)
             FROM unnest($1::int[], $2::int[], $3::bigint[]) AS x (cost_id, position_id, cents)",
            &[&costs, &positions, &cents],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Rechnet die Teile neu. Ein Fehler hält den Service nicht auf.
pub async fn publish(state: &Shared) {
    if let Err(error) = try_publish(state).await {
        eprintln!("Teile der Belege nicht abgelegt: {error}");
    }
}

/// Nach jeder Änderung über die Oberfläche: Positionen, Belege, Aufteilungen oder Bescheide
pub async fn publish_changes(
    State(state): State<Shared>,
    request: Request,
    next: Next,
) -> Response {
    let writes = !matches!(*request.method(), Method::GET | Method::HEAD);
    let response = next.run(request).await;
    if writes {
        publish(&state).await;
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        calc::{Key, MICRO},
        date::Date,
        period::Billing,
    };

    fn position(id: i32, parent_id: Option<i32>) -> PositionRow {
        PositionRow {
            id,
            name: format!("Position {id}"),
            key: Key::Area,
            meter_kind: String::new(),
            meter_unit: String::new(),
            cost_type: None,
            category_ids: Vec::new(),
            sort: 0,
            note: String::new(),
            billing: Billing::Yearly,
            parent_id,
            labor_kind: None,
            labor_percent: None,
        }
    }

    fn cost(id: i32, position_id: i32, amount: i64) -> CostRow {
        CostRow {
            id,
            position_id,
            amount,
            formula: String::new(),
            from: Date::parse("2025-01-01").unwrap(),
            to: Date::parse("2025-12-31").unwrap(),
            note: String::new(),
            transaction_id: None,
            transaction_part: 0,
            labor: None,
        }
    }

    #[test]
    fn parts_add_up_to_each_cost() {
        let positions = [
            position(1, None),
            position(2, Some(1)),
            position(3, Some(1)),
            position(4, None),
        ];
        let known = [Known {
            group: 1,
            amount: 100,
            date: Date::parse("2025-01-01").unwrap(),
            cost_id: None,
            notice_id: Some(1),
            shares: vec![(2, 100 * MICRO / 3), (3, 100 * MICRO / 3)],
        }];
        let costs = [cost(1, 1, 100), cost(2, 1, 101), cost(3, 4, 500)];
        let parts = parts(&costs, &positions, &known);
        for cost in &costs {
            let sum: i64 = parts.iter().filter(|p| p.0 == cost.id).map(|p| p.2).sum();
            assert_eq!(sum, cost.amount);
        }
        // aufgeteilt mit Rest, noch nicht aufgeteilt, ohne Unterpositionen
        assert_eq!(parts.iter().filter(|p| p.0 == 1).count(), 3);
        assert!(parts.iter().any(|p| p.0 == 1 && p.1.is_none()));
        assert!(parts.contains(&(2, Some(1), 101)));
        assert!(parts.contains(&(3, Some(4), 500)));
    }
}
