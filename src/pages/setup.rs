//! Einrichtung eines Objekts: Kostenpositionen mit Umlageschlüssel und Zähler

use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use tokio_postgres::GenericClient;

use super::{BASE, ConfirmForm, NoticeQuery, optional_date, redirect_with};
use crate::{
    calc::Key,
    format::decimal,
    model::{self, COST_TYPES, Category, MeterRow, PositionRow, Property, UnitRow},
    period::Billing,
    web::{AppError, PageResult, Shared, render},
};

// Formulare

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PositionForm {
    pub name: String,
    pub schluessel: String,
    pub zaehlerart: String,
    pub mengeneinheit: String,
    pub kostenart: String,
    pub reihenfolge: String,
    pub notiz: String,
    pub abrechnung: String,
}

struct ValidPosition {
    name: String,
    key: Key,
    meter_kind: String,
    meter_unit: String,
    cost_type: Option<i16>,
    sort: i32,
    note: String,
    billing: Billing,
}

impl PositionForm {
    fn from_row(position: &PositionRow) -> Self {
        Self {
            name: position.name.clone(),
            schluessel: position.key.code().into(),
            zaehlerart: position.meter_kind.clone(),
            mengeneinheit: position.meter_unit.clone(),
            kostenart: position
                .cost_type
                .map(|t| t.to_string())
                .unwrap_or_default(),
            reihenfolge: position.sort.to_string(),
            notiz: position.note.clone(),
            abrechnung: position.billing.code().into(),
        }
    }

    fn empty() -> Self {
        Self {
            schluessel: "area".into(),
            mengeneinheit: "m³".into(),
            reihenfolge: "100".into(),
            abrechnung: Billing::Yearly.code().into(),
            ..Self::default()
        }
    }

    fn validate(&self) -> Result<ValidPosition, Vec<String>> {
        let mut errors = Vec::new();
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            errors.push("Bitte einen Namen eintragen, z. B. Grundsteuer.".into());
        }
        let key = Key::parse(&self.schluessel);
        if key.is_none() {
            errors.push("Bitte einen Umlageschlüssel wählen.".into());
        }
        let meter_kind = self.zaehlerart.trim().to_owned();
        if key == Some(Key::Consumption) && meter_kind.is_empty() {
            errors.push("Bei Verbrauch bitte die Zählerart eintragen, z. B. Wasser.".into());
        }
        let cost_type = match self.kostenart.trim() {
            "" => None,
            text => match text.parse::<i16>() {
                Ok(n) if (1..=17).contains(&n) => Some(n),
                _ => {
                    errors.push("Die Kostenart ist ungültig.".into());
                    None
                }
            },
        };
        let sort = match self.reihenfolge.trim() {
            "" => 100,
            text => text.parse().unwrap_or_else(|_| {
                errors.push("Die Reihenfolge ist keine ganze Zahl.".into());
                100
            }),
        };
        let billing = Billing::parse(&self.abrechnung);
        if billing.is_none() {
            errors.push("Bitte die Abrechnungsart wählen.".into());
        }
        let meter_unit = match self.mengeneinheit.trim() {
            "" => "m³".to_owned(),
            text => text.to_owned(),
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(ValidPosition {
            name,
            key: key.unwrap_or(Key::Area),
            meter_kind: if key == Some(Key::Consumption) {
                meter_kind
            } else {
                String::new()
            },
            meter_unit,
            cost_type,
            sort,
            note: self.notiz.trim().to_owned(),
            billing: billing.unwrap_or(Billing::Yearly),
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MeterForm {
    pub einheit: String,
    pub art: String,
    pub name: String,
    pub nummer: String,
    pub eingebaut: String,
    pub ausgebaut: String,
    pub notiz: String,
}

impl MeterForm {
    fn from_row(meter: &MeterRow) -> Self {
        Self {
            einheit: meter.unit_id.map(|id| id.to_string()).unwrap_or_default(),
            art: meter.kind.clone(),
            name: meter.name.clone(),
            nummer: meter.number.clone(),
            eingebaut: meter.installed.map(|d| d.iso()).unwrap_or_default(),
            ausgebaut: meter.removed.map(|d| d.iso()).unwrap_or_default(),
            notiz: meter.note.clone(),
        }
    }

    fn empty() -> Self {
        Self {
            art: "Wasser".into(),
            ..Self::default()
        }
    }

    fn validate(&self, units: &[UnitRow]) -> Result<MeterRow, Vec<String>> {
        let mut errors = Vec::new();
        let unit_id = match self.einheit.trim() {
            "" => None,
            text => match text
                .parse()
                .ok()
                .filter(|id| units.iter().any(|u| u.id == *id))
            {
                Some(id) => Some(id),
                None => {
                    errors.push("Die Einheit gehört nicht zum Objekt.".into());
                    None
                }
            },
        };
        let kind = self.art.trim().to_owned();
        if kind.is_empty() {
            errors.push("Bitte die Zählerart eintragen, z. B. Wasser.".into());
        }
        let installed = optional_date(&self.eingebaut, "Eingebaut").unwrap_or_else(|e| {
            errors.push(e);
            None
        });
        let removed = optional_date(&self.ausgebaut, "Ausgebaut").unwrap_or_else(|e| {
            errors.push(e);
            None
        });
        if let (Some(installed), Some(removed)) = (installed, removed)
            && removed < installed
        {
            errors.push("Ausgebaut liegt vor eingebaut.".into());
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(MeterRow {
            id: 0,
            unit_id,
            kind,
            name: self.name.trim().to_owned(),
            number: self.nummer.trim().to_owned(),
            installed,
            removed,
            note: self.notiz.trim().to_owned(),
            derived: false,
        })
    }
}

// Seite des Objekts

pub struct PositionView {
    pub id: i32,
    pub name: String,
    pub key: String,
    pub cost_type: String,
    pub billing: &'static str,
    pub categories: Vec<String>,
    pub sort: i32,
    pub note: String,
    pub costs: i64,
}

pub struct MeterView {
    pub id: i32,
    pub unit: String,
    pub kind: String,
    pub name: String,
    pub number: String,
    pub period: String,
    pub last: String,
}

pub struct UnitView {
    pub id: i32,
    pub name: String,
    pub kind: &'static str,
    pub area: String,
}

pub struct Choice {
    pub value: String,
    pub label: String,
}

fn key_choices() -> Vec<Choice> {
    Key::ALL
        .iter()
        .map(|key| Choice {
            value: key.code().into(),
            label: key.label().into(),
        })
        .collect()
}

fn billing_choices() -> Vec<Choice> {
    Billing::ALL
        .iter()
        .map(|billing| Choice {
            value: billing.code().into(),
            label: billing.label().into(),
        })
        .collect()
}

fn cost_type_choices() -> Vec<Choice> {
    COST_TYPES
        .iter()
        .enumerate()
        .map(|(index, name)| Choice {
            value: (index + 1).to_string(),
            label: format!("{}. {name}", index + 1),
        })
        .collect()
}

/// Namen der verknüpften Kategorien, auch nicht (mehr) lesbarer
pub fn category_labels(categories: Option<&[Category]>, ids: &[i32]) -> Vec<String> {
    ids.iter()
        .map(|id| {
            categories
                .unwrap_or_default()
                .iter()
                .find(|c| c.id == *id)
                .map_or_else(|| format!("Kategorie {id}"), Category::label)
        })
        .collect()
}

#[derive(Template)]
#[template(path = "property.html")]
struct PropertyPage {
    nav: &'static str,
    notice: String,
    errors: Vec<String>,
    property: Property,
    units: Vec<UnitView>,
    positions: Vec<PositionView>,
    meters: Vec<MeterView>,
    keys: Vec<Choice>,
    cost_types: Vec<Choice>,
    billings: Vec<Choice>,
    no_categories: bool,
    can_suggest: bool,
    kinds: Vec<String>,
    position: PositionForm,
    meter: MeterForm,
    /// Zähler aus der Zählerverwaltung
    external: bool,
}

async fn property_page(
    db: &impl GenericClient,
    property_id: i32,
    notice: String,
    errors: Vec<String>,
    position: PositionForm,
    meter: MeterForm,
) -> PageResult {
    let property = model::property(db, property_id).await?;
    let units = model::units(db, property_id).await?;
    let positions = model::positions(db, property_id).await?;
    let model::MeterSource {
        meters,
        readings,
        external,
    } = model::meter_source(db, property_id).await?;
    let categories = model::all_categories(db).await?;
    let cost_counts: std::collections::HashMap<i32, i64> = db
        .query(
            "SELECT c.position_id, count(*) FROM operating_costs.costs c
             JOIN operating_costs.positions p ON p.id = c.position_id
             WHERE p.property_id = $1 GROUP BY c.position_id",
            &[&property_id],
        )
        .await?
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    let mut kinds: Vec<String> = meters.iter().map(|m| m.kind.clone()).collect();
    kinds.extend(positions.iter().map(|p| p.meter_kind.clone()));
    kinds.retain(|kind| !kind.is_empty());
    kinds.sort();
    kinds.dedup();
    render(&PropertyPage {
        nav: "nebenkosten",
        notice,
        errors,
        units: units
            .iter()
            .map(|u| UnitView {
                id: u.id,
                name: u.name.clone(),
                kind: u.kind_label(),
                area: u
                    .area
                    .map(|a| format!("{} m²", decimal(a)))
                    .unwrap_or_default(),
            })
            .collect(),
        positions: positions
            .iter()
            .map(|p| PositionView {
                id: p.id,
                name: p.name.clone(),
                key: match p.key {
                    Key::Consumption => {
                        format!("{} ({}, {})", p.key.label(), p.meter_kind, p.meter_unit)
                    }
                    key => key.label().into(),
                },
                cost_type: p.cost_type_label(),
                billing: p.billing.label(),
                categories: category_labels(categories.as_deref(), &p.category_ids),
                sort: p.sort,
                note: p.note.clone(),
                costs: cost_counts.get(&p.id).copied().unwrap_or(0),
            })
            .collect(),
        meters: meters
            .iter()
            .map(|m| {
                let last = readings
                    .iter()
                    .filter(|r| r.meter_id == m.id)
                    .max_by_key(|r| r.date)
                    .map(|r| format!("{} am {}", decimal(r.value), r.date))
                    .unwrap_or_default();
                MeterView {
                    id: m.id,
                    unit: m
                        .unit_id
                        .and_then(|id| units.iter().find(|u| u.id == id))
                        .map_or_else(|| "Hauptzähler".to_owned(), |u| u.name.clone()),
                    kind: m.kind.clone(),
                    name: m.name.clone(),
                    number: m.number.clone(),
                    period: match (m.installed, m.removed) {
                        (None, None) => String::new(),
                        (Some(from), None) => format!("seit {from}"),
                        (None, Some(to)) => format!("bis {to}"),
                        (Some(from), Some(to)) => format!("{from} – {to}"),
                    },
                    last,
                }
            })
            .collect(),
        keys: key_choices(),
        cost_types: cost_type_choices(),
        billings: billing_choices(),
        no_categories: categories.is_none(),
        can_suggest: positions.is_empty()
            && categories
                .as_ref()
                .is_some_and(|c| c.iter().any(|c| c.belongs_to(&property.name))),
        kinds,
        position,
        meter,
        external,
        property,
    })
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<NoticeQuery>,
) -> PageResult {
    let db = state.db().await?;
    property_page(
        &**db,
        id,
        query.hinweis,
        Vec::new(),
        PositionForm::empty(),
        MeterForm::empty(),
    )
    .await
}

fn unique_violation(error: &tokio_postgres::Error) -> bool {
    error.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)
}

pub async fn create_position(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<PositionForm>,
) -> PageResult {
    let db = state.db().await?;
    model::property(&**db, property_id).await?;
    let valid = match form.validate() {
        Ok(valid) => valid,
        Err(errors) => {
            return property_page(
                &**db,
                property_id,
                String::new(),
                errors,
                form,
                MeterForm::empty(),
            )
            .await;
        }
    };
    let result = db
        .execute(
            "INSERT INTO operating_costs.positions
                 (property_id, name, key, meter_kind, meter_unit, cost_type, sort, note, billing)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            &[
                &property_id,
                &valid.name,
                &valid.key.code(),
                &valid.meter_kind,
                &valid.meter_unit,
                &valid.cost_type,
                &valid.sort,
                &valid.note,
                &valid.billing.code(),
            ],
        )
        .await;
    match result {
        Ok(_) => Ok(redirect_with(
            &format!("{BASE}/objekte/{property_id}"),
            &format!("Kostenposition {} angelegt.", valid.name),
        )),
        Err(error) if unique_violation(&error) => {
            property_page(
                &**db,
                property_id,
                String::new(),
                vec![format!("Die Kostenposition {} gibt es schon.", valid.name)],
                form,
                MeterForm::empty(),
            )
            .await
        }
        Err(error) => Err(error.into()),
    }
}

/// Legt je Betriebskosten-Kategorie des Objekts eine Kostenposition an. Wasser und
/// Entwässerung nach Verbrauch, Heizung und Warmwasser als Einzelbetrag, sonst nach Fläche.
pub async fn suggest_positions(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
) -> PageResult {
    let mut db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let categories = model::categories(&**db, &property.name)
        .await?
        .unwrap_or_default();
    let tx = db.transaction().await?;
    let mut created = 0;
    for category in &categories {
        let (key, kind) = match category.cost_type {
            Some(2 | 3) => (Key::Consumption, "Wasser"),
            Some(4..=6) => (Key::Direct, ""),
            _ => (Key::Area, ""),
        };
        let sort = category.cost_type.map_or(100, |t| i32::from(t) * 10);
        let row = tx
            .query_opt(
                "INSERT INTO operating_costs.positions
                     (property_id, name, key, meter_kind, cost_type, sort)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (property_id, name) DO NOTHING
                 RETURNING id",
                &[
                    &property_id,
                    &category.name,
                    &key.code(),
                    &kind,
                    &category.cost_type,
                    &sort,
                ],
            )
            .await?;
        if let Some(row) = row {
            let position_id: i32 = row.get(0);
            tx.execute(
                "INSERT INTO operating_costs.position_categories (position_id, category_id)
                 VALUES ($1, $2)",
                &[&position_id, &category.id],
            )
            .await?;
            created += 1;
        }
    }
    tx.commit().await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}"),
        &format!(
            "{created} Kostenpositionen aus den Kategorien angelegt. Bitte die Umlageschlüssel prüfen."
        ),
    ))
}

#[derive(Template)]
#[template(path = "position.html")]
struct PositionPage {
    nav: &'static str,
    errors: Vec<String>,
    property: Property,
    id: i32,
    costs: i64,
    position: PositionForm,
    keys: Vec<Choice>,
    cost_types: Vec<Choice>,
    billings: Vec<Choice>,
    /// Verknüpfte Kategorien, zugeordnet unter „Kategorien zuordnen“
    categories: Vec<String>,
    kinds: Vec<String>,
}

async fn position_view(
    db: &impl GenericClient,
    id: i32,
    form: Option<PositionForm>,
    errors: Vec<String>,
) -> PageResult {
    let (property_id, position) = model::position(db, id).await?;
    let property = model::property(db, property_id).await?;
    let categories = model::all_categories(db).await?;
    let costs: i64 = db
        .query_one(
            "SELECT count(*) FROM operating_costs.costs WHERE position_id = $1",
            &[&id],
        )
        .await?
        .get(0);
    let mut kinds: Vec<String> = model::meter_source(db, property_id)
        .await?
        .meters
        .into_iter()
        .map(|m| m.kind)
        .collect();
    kinds.sort();
    kinds.dedup();
    render(&PositionPage {
        nav: "nebenkosten",
        errors,
        id,
        costs,
        position: form.unwrap_or_else(|| PositionForm::from_row(&position)),
        keys: key_choices(),
        cost_types: cost_type_choices(),
        billings: billing_choices(),
        categories: category_labels(categories.as_deref(), &position.category_ids),
        kinds,
        property,
    })
}

pub async fn position_page(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    position_view(&**db, id, None, Vec::new()).await
}

pub async fn save_position(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<PositionForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, _) = model::position(&**db, id).await?;
    let valid = match form.validate() {
        Ok(valid) => valid,
        Err(errors) => return position_view(&**db, id, Some(form), errors).await,
    };
    let result = db
        .execute(
            "UPDATE operating_costs.positions SET name = $2, key = $3, meter_kind = $4,
                 meter_unit = $5, cost_type = $6, sort = $7, note = $8, billing = $9
             WHERE id = $1",
            &[
                &id,
                &valid.name,
                &valid.key.code(),
                &valid.meter_kind,
                &valid.meter_unit,
                &valid.cost_type,
                &valid.sort,
                &valid.note,
                &valid.billing.code(),
            ],
        )
        .await;
    match result {
        Ok(_) => Ok(redirect_with(
            &format!("{BASE}/objekte/{property_id}"),
            &format!("Kostenposition {} gespeichert.", valid.name),
        )),
        Err(error) if unique_violation(&error) => {
            let message = format!("Die Kostenposition {} gibt es schon.", valid.name);
            position_view(&**db, id, Some(form), vec![message]).await
        }
        Err(error) => Err(error.into()),
    }
}

pub async fn delete_position(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<ConfirmForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, position) = model::position(&**db, id).await?;
    if form.bestaetigt != "ja" {
        return position_view(
            &**db,
            id,
            None,
            vec!["Zum Löschen bitte „Mit allen Belegen löschen“ ankreuzen.".into()],
        )
        .await;
    }
    db.execute(
        "DELETE FROM operating_costs.positions WHERE id = $1",
        &[&id],
    )
    .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}"),
        &format!("Kostenposition {} gelöscht.", position.name),
    ))
}

// Zähler

pub async fn create_meter(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<MeterForm>,
) -> PageResult {
    let db = state.db().await?;
    let units = model::units(&**db, property_id).await?;
    let meter = match form.validate(&units) {
        Ok(meter) => meter,
        Err(errors) => {
            return property_page(
                &**db,
                property_id,
                String::new(),
                errors,
                PositionForm::empty(),
                form,
            )
            .await;
        }
    };
    db.execute(
        "INSERT INTO operating_costs.meters
             (property_id, unit_id, kind, name, number, installed, removed, note)
         VALUES ($1, $2, $3, $4, $5, $6::text::date, $7::text::date, $8)",
        &[
            &property_id,
            &meter.unit_id,
            &meter.kind,
            &meter.name,
            &meter.number,
            &meter.installed.map(|d| d.iso()),
            &meter.removed.map(|d| d.iso()),
            &meter.note,
        ],
    )
    .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}"),
        "Zähler angelegt.",
    ))
}

#[derive(Template)]
#[template(path = "meter.html")]
struct MeterPage {
    nav: &'static str,
    errors: Vec<String>,
    property: Property,
    id: i32,
    readings: i64,
    meter: MeterForm,
    units: Vec<UnitView>,
    kinds: Vec<String>,
}

async fn meter_view(
    db: &impl GenericClient,
    id: i32,
    form: Option<MeterForm>,
    errors: Vec<String>,
) -> PageResult {
    let row = db
        .query_opt(
            "SELECT property_id FROM operating_costs.meters WHERE id = $1",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    let property_id: i32 = row.get(0);
    let property = model::property(db, property_id).await?;
    let units = model::units(db, property_id).await?;
    let meters = model::meters(db, property_id).await?;
    let meter = meters
        .iter()
        .find(|m| m.id == id)
        .ok_or(AppError::NotFound)?;
    let readings: i64 = db
        .query_one(
            "SELECT count(*) FROM operating_costs.readings WHERE meter_id = $1",
            &[&id],
        )
        .await?
        .get(0);
    let mut kinds: Vec<String> = meters.iter().map(|m| m.kind.clone()).collect();
    kinds.sort();
    kinds.dedup();
    render(&MeterPage {
        nav: "nebenkosten",
        errors,
        id,
        readings,
        meter: form.unwrap_or_else(|| MeterForm::from_row(meter)),
        units: units
            .iter()
            .map(|u| UnitView {
                id: u.id,
                name: u.name.clone(),
                kind: u.kind_label(),
                area: String::new(),
            })
            .collect(),
        kinds,
        property,
    })
}

pub async fn meter_page(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    meter_view(&**db, id, None, Vec::new()).await
}

async fn meter_property(db: &impl GenericClient, id: i32) -> Result<i32, AppError> {
    Ok(db
        .query_opt(
            "SELECT property_id FROM operating_costs.meters WHERE id = $1",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?
        .get(0))
}

pub async fn save_meter(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<MeterForm>,
) -> PageResult {
    let db = state.db().await?;
    let property_id = meter_property(&**db, id).await?;
    let units = model::units(&**db, property_id).await?;
    let meter = match form.validate(&units) {
        Ok(meter) => meter,
        Err(errors) => return meter_view(&**db, id, Some(form), errors).await,
    };
    db.execute(
        "UPDATE operating_costs.meters SET unit_id = $2, kind = $3, name = $4, number = $5,
             installed = $6::text::date, removed = $7::text::date, note = $8
         WHERE id = $1",
        &[
            &id,
            &meter.unit_id,
            &meter.kind,
            &meter.name,
            &meter.number,
            &meter.installed.map(|d| d.iso()),
            &meter.removed.map(|d| d.iso()),
            &meter.note,
        ],
    )
    .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}"),
        "Zähler gespeichert.",
    ))
}

pub async fn delete_meter(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<ConfirmForm>,
) -> PageResult {
    let db = state.db().await?;
    let property_id = meter_property(&**db, id).await?;
    if form.bestaetigt != "ja" {
        return meter_view(
            &**db,
            id,
            None,
            vec!["Zum Löschen bitte „Mit allen Ablesungen löschen“ ankreuzen.".into()],
        )
        .await;
    }
    db.execute("DELETE FROM operating_costs.meters WHERE id = $1", &[&id])
        .await?;
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}"),
        "Zähler gelöscht.",
    ))
}
