//! Übersicht: Objekte mit ihren Abrechnungen und dem Stand der Einrichtung

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Query, State};

use super::NoticeQuery;
use crate::{
    format::euro,
    model, payment,
    web::{PageResult, Shared, render},
};

pub struct StatementRow {
    pub id: i32,
    pub period: String,
    pub letter_date: String,
    pub letters: i64,
    pub generated: i64,
    pub back: String,
    pub refund: String,
    /// Davon nach dem Versand noch offen
    pub back_open: String,
    pub refund_open: String,
    pub deadline: String,
    /// "ok", "bald" oder "vorbei"
    pub deadline_state: &'static str,
}

pub struct PropertyCard {
    pub id: i32,
    pub name: String,
    pub address: String,
    pub positions: i64,
    pub meters: i64,
    pub statements: Vec<StatementRow>,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct Page {
    nav: &'static str,
    notice: String,
    properties: Vec<PropertyCard>,
}

pub async fn page(State(state): State<Shared>, Query(query): Query<NoticeQuery>) -> PageResult {
    let db = state.db().await?;
    let today = model::today(&**db).await?;
    let properties = model::properties(&**db).await?;
    let count = |rows: Vec<tokio_postgres::Row>| -> HashMap<i32, i64> {
        rows.iter().map(|row| (row.get(0), row.get(1))).collect()
    };
    let positions = count(
        db.query(
            "SELECT property_id, count(*) FROM operating_costs.positions GROUP BY property_id",
            &[],
        )
        .await?,
    );
    let meters = model::meter_counts(&**db).await?;
    let figures: HashMap<i32, (i64, i64, i64, i64)> = db
        .query(
            "SELECT s.id, count(l.id), count(l.generated_at),
                    coalesce(sum(round(l.balance * 100)) FILTER (
                        WHERE l.generated_at IS NOT NULL AND l.balance < 0), 0)::bigint,
                    coalesce(sum(round(l.balance * 100)) FILTER (
                        WHERE l.generated_at IS NOT NULL AND l.balance > 0), 0)::bigint
             FROM operating_costs.statements s
             LEFT JOIN operating_costs.letters l ON l.statement_id = s.id
             GROUP BY s.id",
            &[],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), (row.get(1), row.get(2), row.get(3), row.get(4))))
        .collect();
    // Offene Nachzahlungen und Guthaben verschickter Schreiben je Abrechnung
    let payments = payment::payments(&**db).await?;
    let mut open: HashMap<i32, (i64, i64)> = HashMap::new();
    for row in db
        .query(
            "SELECT id, statement_id FROM operating_costs.letters
             WHERE mailed_at IS NOT NULL OR posted_on IS NOT NULL",
            &[],
        )
        .await?
    {
        let letter: i32 = row.get(0);
        if let Some(payment) = payments.get(&letter).filter(|payment| payment.is_open()) {
            let sums = open.entry(row.get(1)).or_default();
            if payment.is_refund() {
                sums.1 -= payment.open();
            } else {
                sums.0 += payment.open();
            }
        }
    }
    let statements = model::statements(&**db, None).await?;
    let cards = properties
        .into_iter()
        .map(|property| PropertyCard {
            positions: positions.get(&property.id).copied().unwrap_or(0),
            meters: meters.get(&property.id).copied().unwrap_or(0),
            statements: statements
                .iter()
                .filter(|s| s.property_id == property.id)
                .map(|s| {
                    let (letters, generated, back, refund) =
                        figures.get(&s.id).copied().unwrap_or_default();
                    let (back_open, refund_open) = open.get(&s.id).copied().unwrap_or_default();
                    let some = |amount: i64| match amount {
                        0 => String::new(),
                        amount => euro(amount),
                    };
                    let deadline = s.deadline();
                    let left = today.days_until(deadline);
                    StatementRow {
                        id: s.id,
                        period: s.period(),
                        letter_date: s.letter_date.to_string(),
                        letters,
                        generated,
                        back: some(-back),
                        refund: some(refund),
                        back_open: some(back_open),
                        refund_open: some(refund_open),
                        deadline: deadline.to_string(),
                        deadline_state: if generated == letters && letters > 0 {
                            "ok"
                        } else if left < 0 {
                            "vorbei"
                        } else if left <= 60 {
                            "bald"
                        } else {
                            "ok"
                        },
                    }
                })
                .collect(),
            address: property.address(),
            id: property.id,
            name: property.name,
        })
        .collect();
    render(&Page {
        nav: "nebenkosten",
        notice: query.hinweis,
        properties: cards,
    })
}
