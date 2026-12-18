//! Belege: Kosten mit Leistungszeitraum je Kostenposition, von Hand oder aus den Umsätzen
//! der Betriebskosten-Kategorien übernommen

use std::collections::BTreeMap;

use askama::Template;
use axum::{
    Form,
    extract::{Multipart, Path, Query, State},
};
use serde::Deserialize;
use tokio_postgres::GenericClient;

use super::{BASE, optional_date, parse_date, redirect_with};
use crate::{
    calc,
    date::Date,
    exchange::{Cell, FormatQuery, Outcome, Table, counts},
    format::{amount_input, euro},
    formula,
    model::{self, Category, CostRow, PositionRow, Property, Transaction},
    web::{AppError, PageResult, Shared, render},
};

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ListQuery {
    pub hinweis: String,
    pub von: String,
    pub bis: String,
    pub position: String,
    /// "ja": ignorierte Umsätze statt der offenen zeigen
    pub ignoriert: String,
}

pub struct Choice {
    pub value: String,
    pub label: String,
}

pub struct Summary {
    pub id: i32,
    pub name: String,
    pub key: String,
    pub count: usize,
    pub amount: String,
    pub covered: i64,
    pub complete: bool,
    /// Einzelbeträge je Mieter brauchen keinen Beleg
    pub direct: bool,
}

pub struct CostView {
    pub id: i32,
    pub position: String,
    pub service: String,
    pub amount: String,
    pub inside: String,
    pub partial: bool,
    pub formula: String,
    pub note: String,
    pub transaction: bool,
}

pub struct Suggestion {
    /// Schlüssel des Umsatzes oder Teils, "123" oder "123-2"
    pub id: String,
    pub date: String,
    pub amount: String,
    pub counterparty: String,
    pub description: String,
    pub category: String,
    pub position: String,
}

#[derive(Template)]
#[template(path = "costs.html")]
struct ListPage {
    nav: &'static str,
    notice: String,
    property: Property,
    from: String,
    to: String,
    days: i64,
    position: String,
    positions: Vec<Choice>,
    summaries: Vec<Summary>,
    total: String,
    costs: Vec<CostView>,
    show_ignored: bool,
    suggestions: Option<Vec<Suggestion>>,
    suggestion_hint: String,
    here: String,
}

/// Voreingestellter Zeitraum: der der letzten Abrechnung, sonst die letzten zwölf Monate
async fn default_period(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<(Date, Date), AppError> {
    if let Some(last) = model::statements(db, Some(property_id)).await?.first() {
        return Ok((last.from, last.to));
    }
    let today = model::today(db).await?;
    let from = today.first_of_month().add_months(-11);
    Ok((from, today.last_of_month()))
}

pub async fn page(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<ListQuery>,
) -> PageResult {
    let db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let (default_from, default_to) = default_period(&**db, property_id).await?;
    let from = optional_date(&query.von, "Von")
        .ok()
        .flatten()
        .unwrap_or(default_from);
    let to = optional_date(&query.bis, "Bis")
        .ok()
        .flatten()
        .filter(|to| *to >= from)
        .unwrap_or(default_to.max(from));
    let period = (from, to);
    let positions = model::positions(&**db, property_id).await?;
    let all_costs = model::costs(&**db, property_id).await?;
    let selected: Option<i32> = query.position.parse().ok();
    let name_of = |id: i32| {
        positions
            .iter()
            .find(|p| p.id == id)
            .map_or_else(String::new, |p| p.name.clone())
    };

    let mut summaries = Vec::new();
    let mut total = 0;
    for position in &positions {
        let costs: Vec<&CostRow> = all_costs
            .iter()
            .filter(|c| c.position_id == position.id)
            .filter(|c| calc::prorate(c.amount, (c.from, c.to), period).0 > 0)
            .collect();
        let amount: i64 = costs
            .iter()
            .map(|c| calc::prorate(c.amount, (c.from, c.to), period).1)
            .sum();
        total += amount;
        let services: Vec<(Date, Date)> = costs.iter().map(|c| (c.from, c.to)).collect();
        let covered = calc::covered_days(&services, period);
        summaries.push(Summary {
            id: position.id,
            name: position.name.clone(),
            key: position.key_text(),
            count: costs.len(),
            amount: euro(amount),
            covered,
            complete: covered == from.days_until(to) + 1,
            direct: position.key == calc::Key::Direct,
        });
    }

    let costs = all_costs
        .iter()
        .filter(|c| selected.is_none_or(|id| c.position_id == id))
        .filter(|c| calc::prorate(c.amount, (c.from, c.to), period).0 > 0)
        .map(|c| {
            let (days, inside) = calc::prorate(c.amount, (c.from, c.to), period);
            CostView {
                id: c.id,
                position: name_of(c.position_id),
                service: format!("{} – {}", c.from, c.to),
                amount: euro(c.amount),
                inside: euro(inside),
                partial: days < c.from.days_until(c.to) + 1,
                formula: c.formula.clone(),
                note: c.note.clone(),
                transaction: c.transaction_id.is_some(),
            }
        })
        .collect();

    // Vorschläge aus den Umsätzen der Kategorien, die einer Position zugeordnet sind
    let show_ignored = query.ignoriert == "ja";
    let categories = model::all_categories(&**db).await?;
    let mut mapped: BTreeMap<i32, Vec<&PositionRow>> = BTreeMap::new();
    for position in &positions {
        for category_id in &position.category_ids {
            mapped.entry(*category_id).or_default().push(position);
        }
    }
    let category_ids: Vec<i32> = mapped.keys().copied().collect();
    let (suggestions, suggestion_hint) = if categories.is_none() {
        (
            None,
            "Die Kategorien und Umsätze sind nicht lesbar.".to_owned(),
        )
    } else if category_ids.is_empty() {
        (
            None,
            "Keine Kostenposition hat eine Kategorie. Unter „Kategorien zuordnen“ verknüpfen, dann werden deren Umsätze hier als Belege vorgeschlagen."
                .to_owned(),
        )
    } else {
        let transactions = model::transactions(
            &**db,
            &category_ids,
            from.add_months(-3),
            to.add_months(12),
            show_ignored,
        )
        .await?;
        let category_name = |id: i32| {
            categories
                .as_ref()
                .and_then(|list| list.iter().find(|c| c.id == id))
                .map_or_else(String::new, Category::label)
        };
        match transactions {
            None => (None, "Die Umsätze sind nicht lesbar.".to_owned()),
            Some(transactions) => (
                Some(
                    transactions
                        .iter()
                        .map(|t| Suggestion {
                            id: t.key(),
                            date: t.date.to_string(),
                            amount: euro(-t.amount),
                            counterparty: t.counterparty.clone(),
                            description: t.description.clone(),
                            category: category_name(t.category_id),
                            position: mapped.get(&t.category_id).map_or_else(String::new, |list| {
                                list.iter()
                                    .map(|p| p.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(" / ")
                            }),
                        })
                        .collect(),
                ),
                format!(
                    "Umsätze der Kategorien mit Buchung vom {} bis {}, die noch kein Beleg sind.",
                    from.add_months(-3),
                    to.add_months(12)
                ),
            ),
        }
    };

    let here = format!(
        "{BASE}/objekte/{property_id}/kosten?von={}&bis={}&position={}{}",
        from.iso(),
        to.iso(),
        query.position,
        if show_ignored { "&ignoriert=ja" } else { "" }
    );
    render(&ListPage {
        nav: "nebenkosten",
        notice: query.hinweis,
        from: from.iso(),
        to: to.iso(),
        days: from.days_until(to) + 1,
        position: query.position,
        positions: positions
            .iter()
            .map(|p| Choice {
                value: p.id.to_string(),
                label: p.name.clone(),
            })
            .collect(),
        summaries,
        total: euro(total),
        costs,
        show_ignored,
        suggestions,
        suggestion_hint,
        here,
        property,
    })
}

// Ein Beleg

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CostForm {
    pub position: String,
    pub betrag: String,
    pub von: String,
    pub bis: String,
    pub notiz: String,
    pub umsatz: String,
    /// "weiter": nach dem Speichern gleich den nächsten Beleg erfassen
    pub weiter: String,
}

struct ValidCost {
    position_id: i32,
    amount: i64,
    formula: String,
    from: Date,
    to: Date,
    note: String,
    transaction_id: Option<i64>,
    transaction_part: i16,
}

impl CostForm {
    fn from_row(cost: &CostRow) -> Self {
        Self {
            position: cost.position_id.to_string(),
            betrag: if cost.formula.is_empty() {
                amount_input(cost.amount)
            } else {
                cost.formula.clone()
            },
            von: cost.from.iso(),
            bis: cost.to.iso(),
            notiz: cost.note.clone(),
            umsatz: cost
                .transaction_id
                .map(|t| model::transaction_key(t, cost.transaction_part))
                .unwrap_or_default(),
            weiter: String::new(),
        }
    }

    fn validate(&self, positions: &[PositionRow]) -> Result<ValidCost, Vec<String>> {
        let mut errors = Vec::new();
        let position_id = self
            .position
            .parse()
            .ok()
            .filter(|id| positions.iter().any(|p| p.id == *id));
        if position_id.is_none() {
            errors.push("Bitte die Kostenposition wählen.".into());
        }
        let amount = match formula::evaluate(&self.betrag) {
            Ok(Some(amount)) => Some(amount),
            Ok(None) => {
                errors.push("Bitte den Betrag eintragen.".into());
                None
            }
            Err(message) => {
                errors.push(message);
                None
            }
        };
        let from = parse_date(&self.von, "Leistung von")
            .map_err(|e| errors.push(e))
            .ok();
        let to = parse_date(&self.bis, "Leistung bis")
            .map_err(|e| errors.push(e))
            .ok();
        if let (Some(from), Some(to)) = (from, to)
            && to < from
        {
            errors.push("Das Ende der Leistung liegt vor ihrem Anfang.".into());
        }
        let transaction = model::parse_transaction_key(&self.umsatz);
        match (position_id, amount, from, to) {
            (Some(position_id), Some(amount), Some(from), Some(to)) if errors.is_empty() => {
                Ok(ValidCost {
                    position_id,
                    amount,
                    formula: if formula::is_formula(&self.betrag) {
                        self.betrag.trim().to_owned()
                    } else {
                        String::new()
                    },
                    from,
                    to,
                    note: self.notiz.trim().to_owned(),
                    transaction_id: transaction.map(|(id, _)| id),
                    transaction_part: transaction.map_or(0, |(_, part)| part),
                })
            }
            _ => Err(errors),
        }
    }
}

#[derive(Template)]
#[template(path = "cost.html")]
struct CostPage {
    nav: &'static str,
    errors: Vec<String>,
    property: Property,
    /// `None` für einen neuen Beleg
    id: Option<i32>,
    form: CostForm,
    positions: Vec<Choice>,
    transaction: Option<TransactionView>,
    preview: String,
    back: String,
    action: String,
}

pub struct TransactionView {
    pub date: String,
    pub amount: String,
    pub counterparty: String,
    pub description: String,
}

impl TransactionView {
    fn from(t: &Transaction) -> Self {
        Self {
            date: t.date.to_string(),
            amount: euro(t.amount),
            counterparty: t.counterparty.clone(),
            description: t.description.clone(),
        }
    }
}

async fn cost_page(
    db: &impl GenericClient,
    property_id: i32,
    id: Option<i32>,
    form: CostForm,
    errors: Vec<String>,
) -> PageResult {
    let property = model::property(db, property_id).await?;
    let positions = model::positions(db, property_id).await?;
    let transaction = model::transaction(db, &form.umsatz).await?;
    let preview = match formula::evaluate(&form.betrag) {
        Ok(Some(amount)) if formula::is_formula(&form.betrag) => format!("= {}", euro(amount)),
        _ => String::new(),
    };
    render(&CostPage {
        nav: "nebenkosten",
        errors,
        back: format!("{BASE}/objekte/{property_id}/kosten"),
        action: match id {
            Some(id) => format!("{BASE}/kosten/{id}"),
            None => format!("{BASE}/objekte/{property_id}/kosten/neu"),
        },
        id,
        positions: positions
            .iter()
            .map(|p| Choice {
                value: p.id.to_string(),
                label: format!("{} ({})", p.name, p.key_text()),
            })
            .collect(),
        transaction: transaction.as_ref().map(TransactionView::from),
        preview,
        form,
        property,
    })
}

/// Leistungszeitraum, der auf den letzten Beleg der Position folgt: gleich lang, bei ganzen
/// Monaten wieder ganze Monate
fn next_period(last: &CostRow) -> (Date, Date) {
    let from = last.to.add_days(1);
    let whole_months = last.from.day == 1 && last.to == last.to.last_of_month();
    if whole_months {
        let months = last.from.months_until(last.to.add_days(1)).max(1);
        (from, from.add_months(months).add_days(-1))
    } else {
        (from, from.add_days(last.from.days_until(last.to)))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewQuery {
    pub position: String,
    pub umsatz: String,
}

pub async fn new_form(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<NewQuery>,
) -> PageResult {
    let db = state.db().await?;
    let positions = model::positions(&**db, property_id).await?;
    let mut form = CostForm {
        position: query.position.clone(),
        ..CostForm::default()
    };
    let mut booked = None;
    if let Some(t) = model::transaction(&**db, &query.umsatz).await? {
        form.umsatz = t.key();
        form.betrag = amount_input(-t.amount);
        form.notiz = [t.counterparty.trim(), t.description.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(": ")
            .chars()
            .take(200)
            .collect();
        if form.position.is_empty()
            && let Some(position) = positions
                .iter()
                .find(|p| p.category_ids.contains(&t.category_id))
        {
            form.position = position.id.to_string();
        }
        booked = Some(t.date);
    }
    if let Ok(position_id) = form.position.parse::<i32>() {
        let costs = model::costs(&**db, property_id).await?;
        let last = costs
            .iter()
            .filter(|c| c.position_id == position_id)
            .max_by_key(|c| (c.to, c.id));
        let period = match (last, booked) {
            (Some(last), _) => Some(next_period(last)),
            (None, Some(date)) => Date::new(date.year, 1, 1).zip(Date::new(date.year, 12, 31)),
            (None, None) => None,
        };
        if let Some((from, to)) = period {
            form.von = from.iso();
            form.bis = to.iso();
        }
    }
    cost_page(&**db, property_id, None, form, Vec::new()).await
}

fn unique_violation(error: &tokio_postgres::Error) -> bool {
    error.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)
}

pub async fn create(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<CostForm>,
) -> PageResult {
    let db = state.db().await?;
    let positions = model::positions(&**db, property_id).await?;
    let cost = match form.validate(&positions) {
        Ok(cost) => cost,
        Err(errors) => return cost_page(&**db, property_id, None, form, errors).await,
    };
    let result = db
        .execute(
            "INSERT INTO operating_costs.costs
                 (position_id, amount, formula, service_from, service_to, note, transaction_id,
                  transaction_part)
             VALUES ($1, round($2::bigint / 100.0, 2), $3, $4::text::date, $5::text::date, $6, $7,
                     $8)",
            &[
                &cost.position_id,
                &cost.amount,
                &cost.formula,
                &cost.from.iso(),
                &cost.to.iso(),
                &cost.note,
                &cost.transaction_id,
                &cost.transaction_part,
            ],
        )
        .await;
    if let Err(error) = result {
        if unique_violation(&error) {
            let message = "Dieser Umsatz ist schon ein Beleg.".to_owned();
            return cost_page(&**db, property_id, None, form, vec![message]).await;
        }
        return Err(error.into());
    }
    let name = positions
        .iter()
        .find(|p| p.id == cost.position_id)
        .map_or("", |p| p.name.as_str());
    let notice = format!("Beleg {} über {} gespeichert.", name, euro(cost.amount));
    if form.weiter == "ja" {
        return Ok(redirect_with(
            &format!("{BASE}/objekte/{property_id}/kosten/neu"),
            &notice,
        ));
    }
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/kosten"),
        &notice,
    ))
}

async fn cost_row(db: &impl GenericClient, id: i32) -> Result<(i32, CostRow), AppError> {
    let row = db
        .query_opt(
            "SELECT p.property_id FROM operating_costs.costs c
             JOIN operating_costs.positions p ON p.id = c.position_id WHERE c.id = $1",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    let property_id: i32 = row.get(0);
    let cost = model::costs(db, property_id)
        .await?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or(AppError::NotFound)?;
    Ok((property_id, cost))
}

pub async fn edit_form(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let (property_id, cost) = cost_row(&**db, id).await?;
    cost_page(
        &**db,
        property_id,
        Some(id),
        CostForm::from_row(&cost),
        Vec::new(),
    )
    .await
}

pub async fn update(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<CostForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, _) = cost_row(&**db, id).await?;
    let positions = model::positions(&**db, property_id).await?;
    let cost = match form.validate(&positions) {
        Ok(cost) => cost,
        Err(errors) => return cost_page(&**db, property_id, Some(id), form, errors).await,
    };
    db.execute(
        "UPDATE operating_costs.costs SET position_id = $2, amount = round($3::bigint / 100.0, 2),
             formula = $4, service_from = $5::text::date, service_to = $6::text::date, note = $7
         WHERE id = $1",
        &[
            &id,
            &cost.position_id,
            &cost.amount,
            &cost.formula,
            &cost.from.iso(),
            &cost.to.iso(),
            &cost.note,
        ],
    )
    .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/kosten"),
        &format!("Beleg über {} gespeichert.", euro(cost.amount)),
    ))
}

pub async fn delete(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let (property_id, cost) = cost_row(&**db, id).await?;
    db.execute("DELETE FROM operating_costs.costs WHERE id = $1", &[&id])
        .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/kosten"),
        &format!(
            "Beleg über {} gelöscht.{}",
            euro(cost.amount),
            if cost.transaction_id.is_some() {
                " Der Umsatz wird wieder vorgeschlagen."
            } else {
                ""
            }
        ),
    ))
}

// Umsätze ignorieren

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct BackForm {
    pub zurueck: String,
}

fn back_to(form: &BackForm) -> String {
    let path = form.zurueck.trim();
    if path.starts_with("/nebenkosten/") && !path.contains("//") {
        path.to_owned()
    } else {
        format!("{BASE}/")
    }
}

pub async fn ignore(
    State(state): State<Shared>,
    Path(key): Path<String>,
    Form(form): Form<BackForm>,
) -> PageResult {
    let (id, part) = model::parse_transaction_key(&key).ok_or(AppError::NotFound)?;
    let db = state.db().await?;
    db.execute(
        "INSERT INTO operating_costs.ignored_transactions (transaction_id, part) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
        &[&id, &part],
    )
    .await?;
    Ok(redirect_with(
        &back_to(&form),
        "Umsatz wird nicht mehr vorgeschlagen.",
    ))
}

pub async fn unignore(
    State(state): State<Shared>,
    Path(key): Path<String>,
    Form(form): Form<BackForm>,
) -> PageResult {
    let (id, part) = model::parse_transaction_key(&key).ok_or(AppError::NotFound)?;
    let db = state.db().await?;
    db.execute(
        "DELETE FROM operating_costs.ignored_transactions WHERE transaction_id = $1 AND part = $2",
        &[&id, &part],
    )
    .await?;
    Ok(redirect_with(
        &back_to(&form),
        "Umsatz wird wieder vorgeschlagen.",
    ))
}

// Export und Import

const COLUMNS: &[&str] = &[
    "position", "von", "bis", "betrag", "rechnung", "notiz", "umsatz",
];

pub async fn export(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<FormatQuery>,
) -> PageResult {
    let db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let positions = model::positions(&**db, property_id).await?;
    let mut table = Table::new(
        format!("belege-{}", crate::store::slug(&property.name)),
        COLUMNS,
    );
    for cost in model::costs(&**db, property_id).await? {
        let name = positions
            .iter()
            .find(|p| p.id == cost.position_id)
            .map(|p| p.name.clone());
        table.rows.push(vec![
            Cell::Text(name),
            Cell::Text(Some(cost.from.iso())),
            Cell::Text(Some(cost.to.iso())),
            Cell::Money(Some(cost.amount)),
            Cell::Text(Some(cost.formula)),
            Cell::Text(Some(cost.note)),
            match cost.transaction_id {
                Some(id) if cost.transaction_part > 0 => {
                    Cell::Text(Some(model::transaction_key(id, cost.transaction_part)))
                }
                id => Cell::Int(id),
            },
        ]);
    }
    table.download(&query.format)
}

/// Neue Belege aus einer Datei. Gleiche Belege (Position, Zeitraum, Betrag) und schon
/// übernommene Umsätze werden übersprungen.
pub async fn import(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    multipart: Multipart,
) -> PageResult {
    let mut db = state.db().await?;
    let back = format!("{BASE}/objekte/{property_id}/kosten");
    let positions = model::positions(&**db, property_id).await?;
    let existing = model::costs(&**db, property_id).await?;
    let mut outcome = Outcome::default();
    let records = outcome.records(multipart).await;
    let mut seen: Vec<(i32, Date, Date, i64)> = existing
        .iter()
        .map(|c| (c.position_id, c.from, c.to, c.amount))
        .collect();
    let mut used: Vec<(i64, i16)> = existing
        .iter()
        .filter_map(|c| Some((c.transaction_id?, c.transaction_part)))
        .collect();
    let mut new = Vec::new();
    let mut skipped = 0;
    for record in &records {
        let Some(name) = record.text("position") else {
            outcome.error(record, "position fehlt");
            continue;
        };
        let Some(position) = positions
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&name))
        else {
            outcome.error(
                record,
                format!("Kostenposition „{name}“ gibt es nicht. Bitte zuerst anlegen."),
            );
            continue;
        };
        let mut form = CostForm {
            position: position.id.to_string(),
            von: record.field("von").unwrap_or_default(),
            bis: record.field("bis").unwrap_or_default(),
            notiz: record.field("notiz").unwrap_or_default(),
            umsatz: record.field("umsatz").unwrap_or_default(),
            ..CostForm::default()
        };
        record.set_amount("betrag", &mut form.betrag);
        if let Some(rechnung) = record.text("rechnung") {
            form.betrag = rechnung;
        }
        let cost = match form.validate(&positions) {
            Ok(cost) => cost,
            Err(errors) => {
                outcome.error(record, errors.join(" "));
                continue;
            }
        };
        let key = (cost.position_id, cost.from, cost.to, cost.amount);
        let link = cost.transaction_id.map(|t| (t, cost.transaction_part));
        if seen.contains(&key) || link.is_some_and(|t| used.contains(&t)) {
            skipped += 1;
            continue;
        }
        seen.push(key);
        used.extend(link);
        new.push(cost);
    }
    if outcome.is_ok() {
        let tx = db.transaction().await?;
        for cost in &new {
            tx.execute(
                "INSERT INTO operating_costs.costs
                     (position_id, amount, formula, service_from, service_to, note, transaction_id,
                      transaction_part)
                 VALUES ($1, round($2::bigint / 100.0, 2), $3, $4::text::date, $5::text::date, $6, $7,
                         $8)",
                &[
                    &cost.position_id,
                    &cost.amount,
                    &cost.formula,
                    &cost.from.iso(),
                    &cost.to.iso(),
                    &cost.note,
                    &cost.transaction_id,
                    &cost.transaction_part,
                ],
            )
            .await?;
        }
        tx.commit().await?;
        outcome.summary.push(format!(
            "Belege: {}.",
            counts(&[(new.len(), "neu"), (skipped, "schon vorhanden")])
        ));
    }
    outcome.render("nebenkosten", "Belege importieren", &back)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn cost(from: &str, to: &str) -> CostRow {
        CostRow {
            id: 1,
            position_id: 1,
            amount: 100,
            formula: String::new(),
            from: d(from),
            to: d(to),
            note: String::new(),
            transaction_id: None,
            transaction_part: 0,
        }
    }

    #[test]
    fn proposes_the_next_period() {
        assert_eq!(
            next_period(&cost("2025-01-01", "2025-12-31")),
            (d("2026-01-01"), d("2026-12-31"))
        );
        assert_eq!(
            next_period(&cost("2025-10-01", "2025-12-31")),
            (d("2026-01-01"), d("2026-03-31"))
        );
        assert_eq!(
            next_period(&cost("2025-06-15", "2026-06-14")),
            (d("2026-06-15"), d("2027-06-14"))
        );
    }
}
