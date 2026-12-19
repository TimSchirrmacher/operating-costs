//! Ablesungen: Zählerstände je Stichtag für alle Zähler eines Objekts

use std::collections::BTreeMap;

use askama::Template;
use axum::{
    Form,
    extract::{Multipart, Path, Query, State},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use tokio_postgres::GenericClient;

use super::{BASE, Fields, field, parse_date, quantity, redirect_with};
use crate::{
    date::Date,
    exchange::{Cell, FormatQuery, Outcome, Table, counts, iso_date},
    filters,
    format::parse_amount,
    model::{self, MeterRow, Property, UnitRow},
    web::{AppError, PageResult, Shared, render},
};

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PageQuery {
    pub hinweis: String,
    /// Stichtag, dessen Stände im Formular stehen
    pub datum: String,
}

pub struct Column {
    pub label: String,
    pub hint: String,
}

pub struct Row {
    pub date: String,
    pub iso: String,
    pub values: Vec<String>,
}

pub struct Input {
    pub id: i32,
    pub label: String,
    pub hint: String,
    pub value: String,
}

#[derive(Template)]
#[template(path = "readings.html")]
struct Page {
    nav: &'static str,
    notice: String,
    errors: Vec<String>,
    property: Property,
    columns: Vec<Column>,
    rows: Vec<Row>,
    date: String,
    existing: bool,
    inputs: Vec<Input>,
}

fn period_hint(meter: &MeterRow) -> String {
    let mut parts = Vec::new();
    if !meter.number.is_empty() {
        parts.push(format!("Nr. {}", meter.number));
    }
    if let Some(from) = meter.installed {
        parts.push(format!("ab {from}"));
    }
    if let Some(to) = meter.removed {
        parts.push(format!("bis {to}"));
    }
    parts.join(", ")
}

async fn view(
    db: &impl GenericClient,
    property_id: i32,
    notice: String,
    errors: Vec<String>,
    date: String,
    entered: Option<&Fields>,
) -> PageResult {
    let property = model::property(db, property_id).await?;
    let units = model::units(db, property_id).await?;
    let meters = model::meters(db, property_id).await?;
    let readings = model::readings(db, property_id).await?;
    let mut by_date: BTreeMap<Date, BTreeMap<i32, i64>> = BTreeMap::new();
    for reading in &readings {
        by_date
            .entry(reading.date)
            .or_default()
            .insert(reading.meter_id, reading.value);
    }
    let selected = Date::parse(&iso_date(&date));
    let stored = selected.and_then(|d| by_date.get(&d));
    let inputs = meters
        .iter()
        .map(|meter| Input {
            id: meter.id,
            label: meter.label(&units),
            hint: period_hint(meter),
            value: match entered {
                Some(fields) => field(fields, &format!("z{}", meter.id)).to_owned(),
                None => quantity(stored.and_then(|values| values.get(&meter.id)).copied()),
            },
        })
        .collect();
    render(&Page {
        nav: "nebenkosten",
        notice,
        errors,
        columns: meters
            .iter()
            .map(|meter| Column {
                label: meter.label(&units),
                hint: period_hint(meter),
            })
            .collect(),
        rows: by_date
            .iter()
            .rev()
            .map(|(date, values)| Row {
                date: date.to_string(),
                iso: date.iso(),
                values: meters
                    .iter()
                    .map(|meter| quantity(values.get(&meter.id).copied()))
                    .collect(),
            })
            .collect(),
        existing: stored.is_some(),
        date: selected.map_or(date, Date::iso),
        inputs,
        property,
    })
}

/// Führt die Zählerverwaltung die Zähler des Objekts, werden dort abgelesen: die eigenen
/// Tabellen zählen für die Abrechnung dann nicht.
async fn elsewhere(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<Option<Response>, AppError> {
    Ok(model::meters_external(db, property_id)
        .await?
        .then(|| Redirect::to(&format!("/zaehler/objekte/{property_id}#ablesen")).into_response()))
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<PageQuery>,
) -> PageResult {
    let db = state.db().await?;
    if let Some(response) = elsewhere(&**db, id).await? {
        return Ok(response);
    }
    view(&**db, id, query.hinweis, Vec::new(), query.datum, None).await
}

/// Stände je Zähler müssen mit der Zeit steigen und in die Einbauzeit fallen
async fn check(
    db: &impl GenericClient,
    meters: &[MeterRow],
    units: &[UnitRow],
) -> Result<Vec<String>, AppError> {
    let ids: Vec<i32> = meters.iter().map(|m| m.id).collect();
    let rows = db
        .query(
            "SELECT meter_id, to_char(read_on, 'YYYY-MM-DD'), round(value * 100)::bigint
             FROM operating_costs.readings WHERE meter_id = ANY($1)
             ORDER BY meter_id, read_on",
            &[&ids],
        )
        .await?;
    let mut errors = Vec::new();
    let mut previous: Option<(i32, Date, i64)> = None;
    for row in &rows {
        let meter_id: i32 = row.get(0);
        let Some(date) = Date::parse(row.get(1)) else {
            continue;
        };
        let value: i64 = row.get(2);
        let Some(meter) = meters.iter().find(|m| m.id == meter_id) else {
            continue;
        };
        let label = meter.label(units);
        if meter.installed.is_some_and(|installed| date < installed) {
            errors.push(format!("{label}: Ablesung am {date} liegt vor dem Einbau."));
        }
        if meter.removed.is_some_and(|removed| date > removed) {
            errors.push(format!(
                "{label}: Ablesung am {date} liegt nach dem Ausbau."
            ));
        }
        if let Some((last_meter, last_date, last_value)) = previous
            && last_meter == meter_id
            && value < last_value
        {
            errors.push(format!(
                "{label}: Stand am {date} ({}) ist kleiner als am {last_date} ({}). \
                 Bei einem Zählertausch den alten Zähler ausbauen und einen neuen anlegen.",
                quantity(Some(value)),
                quantity(Some(last_value)),
            ));
        }
        previous = Some((meter_id, date, value));
    }
    Ok(errors)
}

async fn upsert(
    db: &impl GenericClient,
    meter_id: i32,
    date: Date,
    value: i64,
) -> Result<u64, AppError> {
    Ok(db
        .execute(
            "INSERT INTO operating_costs.readings (meter_id, read_on, value)
             VALUES ($1, $2::text::date, round($3::bigint / 100.0, 2))
             ON CONFLICT (meter_id, read_on) DO UPDATE SET value = excluded.value
             WHERE readings.value IS DISTINCT FROM excluded.value",
            &[&meter_id, &date.iso(), &value],
        )
        .await?)
}

pub async fn save(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    if let Some(response) = elsewhere(&**db, property_id).await? {
        return Ok(response);
    }
    let units = model::units(&**db, property_id).await?;
    let meters = model::meters(&**db, property_id).await?;
    let date_text = field(&fields, "datum").to_owned();
    let mut errors = Vec::new();
    let date = parse_date(&date_text, "Stichtag")
        .map_err(|e| errors.push(e))
        .ok();
    let mut values = Vec::new();
    for meter in &meters {
        let text = field(&fields, &format!("z{}", meter.id));
        match parse_amount(text, false) {
            Ok(value) => values.push((meter.id, value)),
            Err(message) => errors.push(format!("{}: {message}", meter.label(&units))),
        }
    }
    let Some(date) = date.filter(|_| errors.is_empty()) else {
        return view(
            &**db,
            property_id,
            String::new(),
            errors,
            date_text,
            Some(&fields),
        )
        .await;
    };
    let tx = db.transaction().await?;
    let mut changed = 0;
    for (meter_id, value) in values {
        changed += match value {
            Some(value) => upsert(&*tx, meter_id, date, value).await?,
            None => {
                tx.execute(
                    "DELETE FROM operating_costs.readings
                     WHERE meter_id = $1 AND read_on = $2::text::date",
                    &[&meter_id, &date.iso()],
                )
                .await?
            }
        };
    }
    let errors = check(&*tx, &meters, &units).await?;
    if !errors.is_empty() {
        drop(tx);
        return view(
            &**db,
            property_id,
            String::new(),
            errors,
            date_text,
            Some(&fields),
        )
        .await;
    }
    tx.commit().await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/ablesungen"),
        &format!("Ablesung vom {date} gespeichert ({changed} Stände geändert)."),
    ))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DeleteForm {
    pub datum: String,
}

pub async fn delete(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<DeleteForm>,
) -> PageResult {
    let db = state.db().await?;
    if let Some(response) = elsewhere(&**db, property_id).await? {
        return Ok(response);
    }
    let date = match parse_date(&form.datum, "Stichtag") {
        Ok(date) => date,
        Err(message) => {
            return view(
                &**db,
                property_id,
                String::new(),
                vec![message],
                form.datum,
                None,
            )
            .await;
        }
    };
    let deleted = db
        .execute(
            "DELETE FROM operating_costs.readings r USING operating_costs.meters m
             WHERE m.id = r.meter_id AND m.property_id = $1 AND r.read_on = $2::text::date",
            &[&property_id, &date.iso()],
        )
        .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/ablesungen"),
        &format!("{deleted} Stände vom {date} gelöscht."),
    ))
}

const COLUMNS: &[&str] = &[
    "einheit",
    "zaehlerart",
    "zaehler",
    "nummer",
    "datum",
    "stand",
];

pub async fn export(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<FormatQuery>,
) -> PageResult {
    let db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let units = model::units(&**db, property_id).await?;
    let meters = model::meters(&**db, property_id).await?;
    let readings = model::readings(&**db, property_id).await?;
    let mut table = Table::new(
        format!("ablesungen-{}", crate::store::slug(&property.name)),
        COLUMNS,
    );
    for meter in &meters {
        let unit = meter
            .unit_id
            .and_then(|id| units.iter().find(|u| u.id == id))
            .map(|u| u.name.clone());
        for reading in readings.iter().filter(|r| r.meter_id == meter.id) {
            table.rows.push(vec![
                Cell::Text(unit.clone()),
                Cell::Text(Some(meter.kind.clone())),
                Cell::Text(Some(meter.name.clone())),
                Cell::Text(Some(meter.number.clone())),
                Cell::Text(Some(reading.date.iso())),
                Cell::Money(Some(reading.value)),
            ]);
        }
    }
    table.download(&query.format)
}

/// Liest Stände; fehlende Zähler legt der Import an
pub async fn import(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    multipart: Multipart,
) -> PageResult {
    let mut db = state.db().await?;
    if let Some(response) = elsewhere(&**db, property_id).await? {
        return Ok(response);
    }
    let back = format!("{BASE}/objekte/{property_id}/ablesungen");
    let title = "Ablesungen importieren";
    let units = model::units(&**db, property_id).await?;
    let mut meters = model::meters(&**db, property_id).await?;
    let mut outcome = Outcome::default();
    let records = outcome.records(multipart).await;
    let tx = db.transaction().await?;
    let (mut created, mut changed, mut same) = (0, 0, 0);
    for record in &records {
        let unit_id = match record.text("einheit") {
            None => None,
            Some(name) if name.eq_ignore_ascii_case("Hauptzähler") => None,
            Some(name) => match units.iter().find(|u| u.name.eq_ignore_ascii_case(&name)) {
                Some(unit) => Some(unit.id),
                None => {
                    outcome.error(record, format!("Einheit „{name}“ gibt es im Objekt nicht."));
                    continue;
                }
            },
        };
        let Some(kind) = record.text("zaehlerart") else {
            outcome.error(record, "zaehlerart fehlt");
            continue;
        };
        let name = record.field("zaehler").unwrap_or_default();
        let number = record.field("nummer").unwrap_or_default();
        let date = match parse_date(&record.field("datum").unwrap_or_default(), "datum") {
            Ok(date) => date,
            Err(message) => {
                outcome.error(record, message);
                continue;
            }
        };
        let mut text = String::new();
        record.set_amount("stand", &mut text);
        let value = match parse_amount(&text, false) {
            Ok(Some(value)) => value,
            Ok(None) => {
                outcome.error(record, "stand fehlt");
                continue;
            }
            Err(message) => {
                outcome.error(record, message);
                continue;
            }
        };
        let matches = |m: &&MeterRow| {
            m.unit_id == unit_id
                && m.kind.eq_ignore_ascii_case(&kind)
                && m.name.eq_ignore_ascii_case(&name)
                && (number.is_empty() || m.number.is_empty() || m.number == number)
        };
        let meter_id = match meters.iter().find(matches) {
            Some(meter) => meter.id,
            None => {
                let id: i32 = tx
                    .query_one(
                        "INSERT INTO operating_costs.meters (property_id, unit_id, kind, name, number)
                         VALUES ($1, $2, $3, $4, $5) RETURNING id",
                        &[&property_id, &unit_id, &kind, &name, &number],
                    )
                    .await?
                    .get(0);
                meters.push(MeterRow {
                    id,
                    unit_id,
                    kind: kind.clone(),
                    name: name.clone(),
                    number: number.clone(),
                    installed: None,
                    removed: None,
                    note: String::new(),
                    derived: false,
                });
                created += 1;
                id
            }
        };
        if upsert(&*tx, meter_id, date, value).await? > 0 {
            changed += 1;
        } else {
            same += 1;
        }
    }
    if outcome.is_ok() {
        for error in check(&*tx, &meters, &units).await? {
            outcome.errors.push(error);
        }
    }
    if outcome.is_ok() {
        tx.commit().await?;
        outcome.summary.push(format!(
            "Stände: {}.",
            counts(&[(changed, "neu oder geändert"), (same, "unverändert")])
        ));
        if created > 0 {
            outcome
                .summary
                .push(format!("{created} Zähler neu angelegt."));
        }
    }
    outcome.render("nebenkosten", title, &back)
}
