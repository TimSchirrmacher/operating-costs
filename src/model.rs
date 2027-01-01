//! Lesen aus der Datenbank: Objekte und Einheiten (properties_reader), Mietverhältnisse und
//! Sollmieten (rent_check_reader), Kategorien (rules_reader), Umsätze (bank_reader,
//! categorization_reader), Absender (rent_letters_reader) und die eigenen Tabellen.

use std::collections::BTreeMap;

use common::{format::SETTLEMENT, purposes::Purposes, tone::Tone};
use serde::{Deserialize, Serialize};
use tokio_postgres::{GenericClient, Row};

use crate::{
    calc::{self, Key},
    co2,
    date::Date,
    labor,
    period::Billing,
    split::Known,
    web::AppError,
};

pub use common::access::is_missing_access;

pub use common::access::readable;

/// Fehler beim Lesen fremder Daten: fehlt das Recht, eine verständliche Seite
fn foreign(what: &str) -> impl Fn(tokio_postgres::Error) -> AppError + '_ {
    move |error| {
        if is_missing_access(&error) {
            AppError::Unavailable(format!(
                "{what} sind nicht lesbar. Der Stack richtet die Leserechte ein (db-init); \
                 nach dem nächsten Start erscheinen sie hier."
            ))
        } else {
            AppError::Internal(error.into())
        }
    }
}

fn date(row: &Row, index: usize) -> Option<Date> {
    row.get::<_, Option<&str>>(index).and_then(Date::parse)
}

fn required_date(row: &Row, index: usize) -> Result<Date, AppError> {
    date(row, index).ok_or_else(|| AppError::Internal(anyhow::anyhow!("Datum unlesbar")))
}

pub async fn today(db: &impl GenericClient) -> Result<Date, AppError> {
    let row = db
        .query_one("SELECT to_char(current_date, 'YYYY-MM-DD')", &[])
        .await?;
    required_date(&row, 0)
}

// Objekte und Einheiten

#[derive(Clone, Debug)]
pub struct Property {
    pub id: i32,
    pub name: String,
    pub street: String,
    pub postal_code: String,
    pub city: String,
    /// Standard-Abrechnungszeitraum aus properties: erster Monat (1–12) und Länge in Monaten
    pub billing_start: u32,
    pub billing_months: u32,
    /// Verkauft: Ab diesem Tag gehört das Objekt jemand anderem
    pub sold_on: Option<Date>,
}

impl Property {
    /// Abrechnungszeitraum nach dem Standard des Objekts, der den Tag enthält
    pub fn period_containing(&self, date: Date) -> (Date, Date) {
        let months = self.billing_months.clamp(1, 12);
        let start = self.billing_start.clamp(1, 12);
        let index = i64::from(date.year) * 12 + i64::from(date.month) - 1;
        let offset = (index - i64::from(start) + 1).rem_euclid(i64::from(months));
        let first = index - offset;
        let from = Date {
            year: i32::try_from(first.div_euclid(12)).unwrap_or(date.year),
            month: u32::try_from(first.rem_euclid(12)).unwrap_or(0) + 1,
            day: 1,
        };
        let months = i32::try_from(months).unwrap_or(12);
        (from, from.add_months(months).add_days(-1))
    }

    /// Letzter Standard-Zeitraum, der vor `today` endet, bei einem verkauften Objekt vor dem
    /// Verkauf: Den laufenden rechnet der Käufer ab.
    pub fn last_complete_period(&self, today: Date) -> (Date, Date) {
        let today = self.sold_on.map_or(today, |sold| sold.min(today));
        let (from, _) = self.period_containing(today);
        self.period_containing(from.add_days(-1))
    }

    /// Nächster Zeitraum nach einer Abrechnung bis `last_to`: ab dem Folgetag bis zum Ende des
    /// Standard-Zeitraums, in den dieser Tag fällt
    pub fn period_after(&self, last_to: Date) -> (Date, Date) {
        let from = last_to.add_days(1);
        (from, self.period_containing(from).1)
    }

    /// "Musterstraße 1, 12345 Ort"
    pub fn address(&self) -> String {
        let place = format!("{} {}", self.postal_code, self.city);
        [self.street.trim(), place.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn property_from(row: &Row) -> Property {
    Property {
        id: row.get(0),
        name: row.get(1),
        street: row.get(2),
        postal_code: row.get(3),
        city: row.get(4),
        billing_start: u32::try_from(row.get::<_, i32>(5)).unwrap_or(1),
        billing_months: u32::try_from(row.get::<_, i32>(6)).unwrap_or(12),
        sold_on: date(row, 7),
    }
}

/// Abrechnungszeitraum und Verkauf über JSON, damit ein älteres properties ohne die Spalten nicht stört
const PROPERTY_COLUMNS: &str = "id, name, coalesce(street, ''), coalesce(postal_code, ''),
    coalesce(city, ''), coalesce((to_jsonb(p) ->> 'billing_start_month')::int, 1),
    coalesce((to_jsonb(p) ->> 'billing_months')::int, 12), to_jsonb(p) ->> 'sold_on'";

pub async fn properties(db: &impl GenericClient) -> Result<Vec<Property>, AppError> {
    let rows = db
        .query(
            &format!("SELECT {PROPERTY_COLUMNS} FROM properties.properties p ORDER BY name"),
            &[],
        )
        .await
        .map_err(foreign("Die Objekte"))?;
    Ok(rows.iter().map(property_from).collect())
}

pub async fn property(db: &impl GenericClient, id: i32) -> Result<Property, AppError> {
    let row = db
        .query_opt(
            &format!("SELECT {PROPERTY_COLUMNS} FROM properties.properties p WHERE id = $1"),
            &[&id],
        )
        .await
        .map_err(foreign("Die Objekte"))?;
    row.as_ref().map(property_from).ok_or(AppError::NotFound)
}

#[derive(Clone, Debug)]
pub struct UnitRow {
    pub id: i32,
    pub name: String,
    pub kind: String,
    pub location: String,
    /// Hundertstel m²
    pub area: Option<i64>,
}

impl UnitRow {
    /// Wohnungen und Gewerbe nehmen an der Abrechnung teil, Stellplätze und Photovoltaik nicht
    pub fn is_default(&self) -> bool {
        matches!(self.kind.as_str(), "apartment" | "commercial")
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "apartment" => "Wohnung",
            "commercial" => "Gewerbe",
            "parking" => "Stellplatz",
            "solar" => "Photovoltaik",
            _ => "Sonstiges",
        }
    }

    pub fn calc(&self) -> calc::Unit {
        calc::Unit {
            id: self.id,
            name: self.name.clone(),
            area: self.area,
        }
    }
}

pub async fn units(db: &impl GenericClient, property_id: i32) -> Result<Vec<UnitRow>, AppError> {
    let rows = db
        .query(
            "SELECT id, name, kind, coalesce(location, ''), round(area * 100)::bigint
             FROM properties.units WHERE property_id = $1 ORDER BY name",
            &[&property_id],
        )
        .await
        .map_err(foreign("Die Einheiten"))?;
    Ok(rows
        .iter()
        .map(|row| UnitRow {
            id: row.get(0),
            name: row.get(1),
            kind: row.get(2),
            location: row.get(3),
            area: row.get(4),
        })
        .collect())
}

// Mietverhältnisse

#[derive(Clone, Debug)]
pub struct ContractRow {
    pub calc: calc::Contract,
    /// Sprache der Schreiben: "de" oder "en"
    pub language: String,
    /// Persönliche Ansprache („du“)
    pub informal: bool,
    /// Nur in dieser Abrechnung, nicht in der Eingangskontrolle (negative ID)
    pub local: bool,
    /// Mietzeit laut Eingangskontrolle, wenn die Abrechnung eine andere verwendet
    pub original: Option<(Date, Option<Date>)>,
}

impl ContractRow {
    pub fn id(&self) -> i32 {
        self.calc.id
    }

    pub fn tenant(&self) -> &str {
        &self.calc.tenant
    }
}

/// Mietverhältnisse der Einheiten mit ihren Sollmieten
pub async fn contracts(
    db: &impl GenericClient,
    unit_ids: &[i32],
) -> Result<Vec<ContractRow>, AppError> {
    let rows = db
        .query(
            // language und informal über to_jsonb, solange die Spalte bei einem älteren rent-check
            // fehlt
            "SELECT id, tenant, unit_id, to_char(start_month, 'YYYY-MM-DD'),
                    to_char(end_month, 'YYYY-MM-DD'), coalesce(to_jsonb(c) ->> 'language', 'de'),
                    coalesce((to_jsonb(c) ->> 'informal')::boolean, false)
             FROM rent_check.contracts c WHERE unit_id = ANY($1) ORDER BY start_month, id",
            &[&unit_ids],
        )
        .await
        .map_err(foreign("Die Mietverhältnisse der Eingangskontrolle"))?;
    let ids: Vec<i32> = rows.iter().map(|row| row.get(0)).collect();
    let amount_rows = db
        .query(
            "SELECT contract_id, to_char(valid_from, 'YYYY-MM-DD'), round(prepayment * 100)::bigint
             FROM rent_check.amounts WHERE contract_id = ANY($1)
             ORDER BY contract_id, valid_from",
            &[&ids],
        )
        .await
        .map_err(foreign("Die Sollmieten der Eingangskontrolle"))?;
    let mut amounts: BTreeMap<i32, Vec<calc::Amount>> = BTreeMap::new();
    for row in &amount_rows {
        if let Some(from) = date(row, 1) {
            amounts.entry(row.get(0)).or_default().push(calc::Amount {
                from,
                prepayment: row.get(2),
            });
        }
    }
    let mut contracts = Vec::new();
    for row in &rows {
        let id: i32 = row.get(0);
        contracts.push(ContractRow {
            calc: calc::Contract {
                id,
                tenant: row.get(1),
                unit_id: row.get(2),
                start: required_date(row, 3)?,
                end: date(row, 4).map(Date::last_of_month),
                amounts: amounts.remove(&id).unwrap_or_default(),
            },
            language: row.get(5),
            informal: row.get(6),
            local: false,
            original: None,
        });
    }
    Ok(contracts)
}

/// Mietzeit einer Abrechnung, die von der Eingangskontrolle abweicht, oder ein
/// Mietverhältnis nur dieser Abrechnung
#[derive(Clone, Debug)]
pub struct TenancyRow {
    pub id: i32,
    /// Mietverhältnis der Eingangskontrolle; leer: nur in dieser Abrechnung
    pub contract_id: Option<i32>,
    pub unit_id: i32,
    pub tenant: String,
    pub start: Date,
    pub end: Option<Date>,
    pub language: String,
}

impl TenancyRow {
    /// Kennung in Rechnung und Schreiben: das Mietverhältnis der Eingangskontrolle, negativ
    /// für eines nur dieser Abrechnung
    pub fn contract_key(&self) -> i32 {
        self.contract_id.unwrap_or(-self.id)
    }
}

pub async fn tenancies(
    db: &impl GenericClient,
    statement_id: i32,
) -> Result<Vec<TenancyRow>, AppError> {
    let rows = db
        .query(
            "SELECT id, contract_id, unit_id, tenant,
                    to_char(start_date, 'YYYY-MM-DD'), to_char(end_date, 'YYYY-MM-DD'), language
             FROM operating_costs.tenancies WHERE statement_id = $1
             ORDER BY unit_id, start_date, id",
            &[&statement_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(TenancyRow {
                id: row.get(0),
                contract_id: row.get(1),
                unit_id: row.get(2),
                tenant: row.get(3),
                start: required_date(row, 4)?,
                end: date(row, 5),
                language: row.get(6),
            })
        })
        .collect()
}

/// Mietverhältnisse einer Abrechnung: die der Eingangskontrolle mit den abweichenden
/// Mietzeiten der Abrechnung, dazu die nur in dieser Abrechnung
pub fn apply_tenancies(
    contracts: &mut Vec<ContractRow>,
    tenancies: &[TenancyRow],
    unit_ids: &[i32],
) {
    for tenancy in tenancies {
        match tenancy.contract_id {
            Some(id) => {
                if let Some(contract) = contracts.iter_mut().find(|c| c.id() == id) {
                    contract.original = Some((contract.calc.start, contract.calc.end));
                    contract.calc.start = tenancy.start;
                    contract.calc.end = tenancy.end;
                }
            }
            None if unit_ids.contains(&tenancy.unit_id) => contracts.push(ContractRow {
                calc: calc::Contract {
                    id: tenancy.contract_key(),
                    tenant: tenancy.tenant.clone(),
                    unit_id: tenancy.unit_id,
                    start: tenancy.start,
                    end: tenancy.end,
                    amounts: Vec::new(),
                },
                language: tenancy.language.clone(),
                informal: false,
                local: true,
                original: None,
            }),
            None => {}
        }
    }
    contracts.sort_by_key(|c| (c.calc.start, c.id()));
}

/// Mietverhältnisse der Einheiten einer Abrechnung mit deren abweichenden Mietzeiten
pub async fn statement_contracts(
    db: &impl GenericClient,
    statement: &Statement,
) -> Result<Vec<ContractRow>, AppError> {
    let mut contracts = contracts(db, &statement.unit_ids).await?;
    let tenancies = tenancies(db, statement.id).await?;
    apply_tenancies(&mut contracts, &tenancies, &statement.unit_ids);
    Ok(contracts)
}

// Kostenpositionen und Belege

/// Betriebskostenarten nach § 2 BetrKV
pub const COST_TYPES: [&str; 17] = [
    "Grundsteuer",
    "Wasserversorgung",
    "Entwässerung",
    "Heizung",
    "Warmwasser",
    "Verbundene Heizungs- und Warmwasseranlagen",
    "Aufzug",
    "Straßenreinigung und Müllbeseitigung",
    "Gebäudereinigung und Ungezieferbekämpfung",
    "Gartenpflege",
    "Beleuchtung",
    "Schornsteinreinigung",
    "Sach- und Haftpflichtversicherung",
    "Hauswart",
    "Antenne und Breitbandnetz",
    "Wäschepflege",
    "Sonstige Betriebskosten",
];

pub fn cost_type_label(number: Option<i16>) -> String {
    number
        .and_then(|n| usize::try_from(n).ok())
        .and_then(|n| {
            COST_TYPES
                .get(n.wrapping_sub(1))
                .map(|name| format!("{n}. {name}"))
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
pub struct PositionRow {
    pub id: i32,
    pub name: String,
    pub key: Key,
    pub meter_kind: String,
    pub meter_unit: String,
    pub cost_type: Option<i16>,
    /// Kategorien aus category-rules, deren Umsätze als Belege vorgeschlagen werden
    pub category_ids: Vec<i32>,
    pub sort: i32,
    pub note: String,
    /// Abrechnungsart: für welchen Zeitraum eine Zahlung gilt
    pub billing: Billing,
    /// Sammelposition, deren Belege auch auf diese Position aufgeteilt werden
    pub parent_id: Option<i32>,
    /// Art in der Steuerbescheinigung, `None` = noch nicht eingeordnet
    pub labor_kind: Option<labor::Kind>,
    /// Anteil der Arbeitskosten in Hundertstel Prozent, für Belege ohne eigene Angabe
    pub labor_percent: Option<i64>,
}

/// Sammelpositionen: Positionen mit Unterpositionen
pub fn groups(positions: &[PositionRow]) -> std::collections::BTreeSet<i32> {
    positions.iter().filter_map(|p| p.parent_id).collect()
}

/// Sammelposition je Unterposition
pub fn parents(positions: &[PositionRow]) -> std::collections::BTreeMap<i32, i32> {
    positions
        .iter()
        .filter_map(|p| Some((p.id, p.parent_id?)))
        .collect()
}

impl PositionRow {
    pub fn calc(&self) -> calc::Position {
        calc::Position {
            id: self.id,
            name: self.name.clone(),
            key: self.key,
            meter_kind: self.meter_kind.clone(),
        }
    }

    /// Einheit der Schlüsselmenge
    pub fn quantity_unit(&self) -> &str {
        match self.key {
            Key::Area => "m²",
            Key::Units => "Einh.",
            Key::Consumption => &self.meter_unit,
            Key::Direct => "",
        }
    }

    /// "m² Wohnfläche", "m³ Verbrauch", wie im Schreiben
    pub fn key_text(&self) -> String {
        self.key_text_in("de")
    }

    /// Wie `key_text`, englisch "m² living space", "m³ consumption"
    pub fn key_text_in(&self, language: &str) -> String {
        let english = language == "en";
        match (self.key, english) {
            (Key::Area, false) => "m² Wohnfläche".into(),
            (Key::Area, true) => "m² living space".into(),
            (Key::Units, false) => "Wohneinheiten".into(),
            (Key::Units, true) => "residential units".into(),
            (Key::Consumption, false) => format!("{} Verbrauch", self.meter_unit),
            (Key::Consumption, true) => format!("{} consumption", self.meter_unit),
            (Key::Direct, false) => "lt. Abrechnung".into(),
            (Key::Direct, true) => "per separate statement".into(),
        }
    }

    pub fn cost_type_label(&self) -> String {
        cost_type_label(self.cost_type)
    }
}

pub async fn positions(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<Vec<PositionRow>, AppError> {
    let rows = db
        .query(
            "SELECT p.id, p.name, p.key, p.meter_kind, p.meter_unit, p.cost_type,
                    coalesce((SELECT array_agg(pc.category_id ORDER BY pc.category_id)
                              FROM operating_costs.position_categories pc
                              WHERE pc.position_id = p.id), '{}'),
                    p.sort, p.note, p.billing, p.parent_id, p.labor_kind,
                    round(p.labor_percent * 100)::bigint
             FROM operating_costs.positions p
             LEFT JOIN operating_costs.positions g ON g.id = p.parent_id
             WHERE p.property_id = $1
             -- Unterpositionen direkt nach ihrer Sammelposition
             ORDER BY coalesce(g.sort, p.sort), coalesce(g.name, p.name), p.parent_id NULLS FIRST,
                      p.sort, p.name",
            &[&property_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| PositionRow {
            id: row.get(0),
            name: row.get(1),
            key: Key::parse(row.get(2)).unwrap_or(Key::Area),
            meter_kind: row.get(3),
            meter_unit: row.get(4),
            cost_type: row.get(5),
            category_ids: row.get(6),
            sort: row.get(7),
            note: row.get(8),
            billing: Billing::parse(row.get(9)).unwrap_or(Billing::Yearly),
            parent_id: row.get(10),
            labor_kind: row.get::<_, Option<&str>>(11).and_then(labor::Kind::parse),
            labor_percent: row.get(12),
        })
        .collect())
}

pub async fn position(db: &impl GenericClient, id: i32) -> Result<(i32, PositionRow), AppError> {
    let row = db
        .query_opt(
            "SELECT property_id FROM operating_costs.positions WHERE id = $1",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    let property_id: i32 = row.get(0);
    let position = positions(db, property_id)
        .await?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or(AppError::NotFound)?;
    Ok((property_id, position))
}

#[derive(Clone, Debug)]
pub struct CostRow {
    pub id: i32,
    pub position_id: i32,
    pub amount: i64,
    pub formula: String,
    pub from: Date,
    pub to: Date,
    pub note: String,
    pub transaction_id: Option<i64>,
    pub transaction_part: i16,
    /// Davon Arbeitskosten laut Rechnung, für die Steuerbescheinigung
    pub labor: Option<i64>,
}

impl CostRow {
    /// Für die Rechnung: mit Rechnung so genau wie in einer Tabelle, sonst der Betrag
    pub fn calc(&self) -> calc::Cost {
        let exact = crate::formula::evaluate_micro(&self.formula)
            .ok()
            .flatten()
            // Nur, solange die Rechnung zum gespeicherten Betrag passt
            .filter(|micro| (micro - i128::from(self.amount) * calc::MICRO).abs() < calc::MICRO);
        calc::Cost {
            id: self.id,
            position_id: self.position_id,
            micro: exact.unwrap_or(i128::from(self.amount) * calc::MICRO),
            from: self.from,
            to: self.to,
        }
    }
}

pub async fn costs(db: &impl GenericClient, property_id: i32) -> Result<Vec<CostRow>, AppError> {
    let rows = db
        .query(
            "SELECT c.id, c.position_id, round(c.amount * 100)::bigint, c.formula,
                    to_char(c.service_from, 'YYYY-MM-DD'), to_char(c.service_to, 'YYYY-MM-DD'),
                    c.note, c.transaction_id, c.transaction_part,
                    round(c.labor * 100)::bigint
             FROM operating_costs.costs c
             JOIN operating_costs.positions p ON p.id = c.position_id
             WHERE p.property_id = $1
             ORDER BY c.service_from, c.service_to, c.id",
            &[&property_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(CostRow {
                id: row.get(0),
                position_id: row.get(1),
                amount: row.get(2),
                formula: row.get(3),
                from: required_date(row, 4)?,
                to: required_date(row, 5)?,
                note: row.get(6),
                transaction_id: row.get(7),
                transaction_part: row.get(8),
                labor: row.get(9),
            })
        })
        .collect()
}

// Aufteilung der Belege von Sammelpositionen

/// Rate eines Bescheids
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Installment {
    /// Fälligkeit wie "2025-02-15"; keine: der Bescheid nennt nur Jahresbeträge
    pub due: Option<String>,
    /// Cent
    pub total: i64,
}

/// Komponente eines Bescheids
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Component {
    pub label: String,
    /// Cent je Rate
    pub amounts: Vec<i64>,
    /// "p12" für Position 12, "neu:Grundsteuer" für eine vorgeschlagene neue Unterposition,
    /// leer für nicht umlegen
    pub target: String,
}

impl Component {
    pub fn position_id(&self) -> Option<i32> {
        self.target.strip_prefix('p')?.parse().ok()
    }

    pub fn amount(&self, column: usize) -> i64 {
        self.amounts.get(column).copied().unwrap_or(0)
    }
}

/// Inhalt eines Bescheids: eine Spalte je Rate, eine Zeile je Komponente
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Content {
    pub columns: Vec<Installment>,
    pub rows: Vec<Component>,
}

#[derive(Clone, Debug)]
pub struct SplitRow {
    pub id: i32,
    /// Sammelposition
    pub position_id: i32,
    pub title: String,
    pub from: Date,
    pub to: Option<Date>,
    /// Gesamtbetrag laut Bescheid in Cent
    pub total: Option<i64>,
    pub file: String,
    pub file_name: String,
    pub preview: String,
    pub recognized: String,
    pub content: Content,
    /// Geprüft und gespeichert; vorher zählt der Bescheid nicht
    pub confirmed: bool,
    /// Wird gerade gelesen
    pub scanning: bool,
    /// Ergebnis des letzten Lesens
    pub scan_note: String,
}

impl SplitRow {
    pub fn name(&self) -> &str {
        match self.title.trim() {
            "" => "Bescheid",
            title => title,
        }
    }

    /// Gilt an diesem Tag; ohne „Bis“ auch danach
    pub fn covers(&self, day: Date) -> bool {
        self.from <= day && self.to.is_none_or(|to| day <= to)
    }

    /// Fälligkeit einer Rate, ohne Angabe der Beginn des Bescheids
    pub fn due(&self, column: usize) -> Date {
        self.content
            .columns
            .get(column)
            .and_then(|c| Date::parse(c.due.as_deref()?))
            .unwrap_or(self.from)
    }

    /// Die Raten als bekannte Aufteilungen für Belege über dieselbe Summe
    pub fn known(&self) -> Vec<Known> {
        if !self.confirmed {
            return Vec::new();
        }
        self.content
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.total != 0)
            .map(|(index, column)| {
                let mut shares: Vec<(i32, i128)> = Vec::new();
                for row in &self.content.rows {
                    let Some(id) = row.position_id() else {
                        continue;
                    };
                    let micro = i128::from(row.amount(index)) * calc::MICRO;
                    match shares.iter_mut().find(|(p, _)| *p == id) {
                        Some((_, sum)) => *sum += micro,
                        None => shares.push((id, micro)),
                    }
                }
                Known {
                    group: self.position_id,
                    amount: column.total,
                    date: self.due(index),
                    cost_id: None,
                    notice_id: Some(self.id),
                    shares,
                }
            })
            .collect()
    }
}

/// Bekannte Aufteilungen eines Objekts: die eigenen der Belege und die Raten der Bescheide
pub async fn known_splits(
    db: &impl GenericClient,
    property_id: i32,
    notices: &[SplitRow],
) -> Result<Vec<Known>, AppError> {
    let rows = db
        .query(
            "SELECT s.cost_id, c.position_id, round(s.amount * 100)::bigint,
                    to_char(c.service_from, 'YYYY-MM-DD'), s.split_id,
                    array(SELECT x.position_id FROM operating_costs.cost_shares x
                          WHERE x.cost_id = s.cost_id ORDER BY x.position_id),
                    array(SELECT round(x.amount * 100000000)::bigint
                          FROM operating_costs.cost_shares x
                          WHERE x.cost_id = s.cost_id ORDER BY x.position_id)
             FROM operating_costs.cost_splits s
             JOIN operating_costs.costs c ON c.id = s.cost_id
             JOIN operating_costs.positions p ON p.id = c.position_id
             WHERE p.property_id = $1
             ORDER BY c.service_from, s.cost_id",
            &[&property_id],
        )
        .await?;
    let mut known = Vec::new();
    for row in &rows {
        let ids: Vec<i32> = row.get(5);
        let amounts: Vec<i64> = row.get(6);
        known.push(Known {
            cost_id: Some(row.get(0)),
            group: row.get(1),
            amount: row.get(2),
            date: required_date(row, 3)?,
            notice_id: row.get(4),
            shares: ids
                .into_iter()
                .zip(amounts.into_iter().map(i128::from))
                .collect(),
        });
    }
    known.extend(notices.iter().flat_map(SplitRow::known));
    Ok(known)
}

/// Eigene Aufteilung eines Belegs: (Unterposition, Millionstel Cent)
pub async fn save_cost_split(
    db: &impl GenericClient,
    cost_id: i32,
    notice_id: Option<i32>,
    shares: &[(i32, i128)],
) -> Result<(), AppError> {
    db.execute(
        "DELETE FROM operating_costs.cost_splits WHERE cost_id = $1",
        &[&cost_id],
    )
    .await?;
    db.execute(
        "INSERT INTO operating_costs.cost_splits (cost_id, split_id, amount)
         SELECT id, $2, amount FROM operating_costs.costs WHERE id = $1",
        &[&cost_id, &notice_id],
    )
    .await?;
    for (position_id, micro) in shares.iter().filter(|(_, micro)| *micro != 0) {
        db.execute(
            "INSERT INTO operating_costs.cost_shares (cost_id, position_id, amount)
             VALUES ($1, $2, round($3::bigint / 100000000.0, 8))",
            &[
                &cost_id,
                position_id,
                &i64::try_from(*micro).map_err(anyhow::Error::from)?,
            ],
        )
        .await?;
    }
    Ok(())
}

async fn split_rows(
    db: &impl GenericClient,
    condition: &str,
    id: i32,
) -> Result<Vec<SplitRow>, AppError> {
    let rows = db
        .query(
            &format!(
                "SELECT s.id, s.position_id, s.title, to_char(s.valid_from, 'YYYY-MM-DD'),
                        to_char(s.valid_to, 'YYYY-MM-DD'), round(s.total * 100)::bigint, s.file,
                        s.file_name, s.preview, s.recognized, s.reading, s.confirmed, s.scanning,
                        s.scan_note
                 FROM operating_costs.splits s
                 JOIN operating_costs.positions p ON p.id = s.position_id
                 WHERE {condition}
                 ORDER BY s.position_id, s.valid_from, s.id"
            ),
            &[&id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(SplitRow {
                id: row.get(0),
                position_id: row.get(1),
                title: row.get(2),
                from: required_date(row, 3)?,
                to: date(row, 4),
                total: row.get(5),
                file: row.get(6),
                file_name: row.get(7),
                preview: row.get(8),
                recognized: row.get(9),
                content: serde_json::from_value(row.get(10)).unwrap_or_default(),
                confirmed: row.get(11),
                scanning: row.get(12),
                scan_note: row.get(13),
            })
        })
        .collect()
}

/// Bescheide aller Sammelpositionen eines Objekts
pub async fn splits(db: &impl GenericClient, property_id: i32) -> Result<Vec<SplitRow>, AppError> {
    split_rows(db, "p.property_id = $1", property_id).await
}

/// Ein Bescheid mit dem Objekt, zu dem er gehört
pub async fn split(db: &impl GenericClient, id: i32) -> Result<(i32, SplitRow), AppError> {
    let property_id: i32 = db
        .query_opt(
            "SELECT p.property_id FROM operating_costs.splits s
             JOIN operating_costs.positions p ON p.id = s.position_id WHERE s.id = $1",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?
        .get(0);
    let split = split_rows(db, "s.id = $1", id)
        .await?
        .into_iter()
        .next()
        .ok_or(AppError::NotFound)?;
    Ok((property_id, split))
}

// Zähler

#[derive(Clone, Debug)]
pub struct MeterRow {
    pub id: i32,
    pub unit_id: Option<i32>,
    pub kind: String,
    pub name: String,
    pub number: String,
    pub installed: Option<Date>,
    pub removed: Option<Date>,
    pub note: String,
    /// Berechneter Zähler der Zählerverwaltung (aus anderen Zählern)
    pub derived: bool,
}

impl MeterRow {
    pub fn calc(&self) -> calc::Meter {
        calc::Meter {
            id: self.id,
            unit_id: self.unit_id,
            kind: self.kind.clone(),
            name: self.name.clone(),
            installed: self.installed,
            removed: self.removed,
        }
    }

    /// "WE1 · Wasser Bad" oder "Hauptzähler · Wasser"
    pub fn label(&self, units: &[UnitRow]) -> String {
        let place = self
            .unit_id
            .and_then(|id| units.iter().find(|unit| unit.id == id))
            .map_or_else(|| "Hauptzähler".to_owned(), |unit| unit.name.clone());
        format!("{place} · {} {}", self.kind, self.name)
            .trim_end()
            .to_owned()
    }
}

pub async fn meters(db: &impl GenericClient, property_id: i32) -> Result<Vec<MeterRow>, AppError> {
    let rows = db
        .query(
            "SELECT id, unit_id, kind, name, number, to_char(installed, 'YYYY-MM-DD'),
                    to_char(removed, 'YYYY-MM-DD'), note
             FROM operating_costs.meters WHERE property_id = $1
             ORDER BY unit_id NULLS LAST, kind, installed NULLS FIRST, name, id",
            &[&property_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| MeterRow {
            id: row.get(0),
            unit_id: row.get(1),
            kind: row.get(2),
            name: row.get(3),
            number: row.get(4),
            installed: date(row, 5),
            removed: date(row, 6),
            note: row.get(7),
            derived: false,
        })
        .collect())
}

pub async fn readings(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<Vec<calc::Reading>, AppError> {
    let rows = db
        .query(
            "SELECT r.meter_id, to_char(r.read_on, 'YYYY-MM-DD'), round(r.value * 100)::bigint
             FROM operating_costs.readings r
             JOIN operating_costs.meters m ON m.id = r.meter_id
             WHERE m.property_id = $1 ORDER BY r.read_on, r.meter_id",
            &[&property_id],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(calc::Reading {
                meter_id: row.get(0),
                date: required_date(row, 1)?,
                value: row.get(2),
                estimated: false,
            })
        })
        .collect()
}

/// Zähler und Stände eines Objekts für die Abrechnung
pub struct MeterSource {
    pub meters: Vec<MeterRow>,
    pub readings: Vec<calc::Reading>,
    /// Aus der Zählerverwaltung (Service meters) statt aus den eigenen Tabellen
    pub external: bool,
}

/// Führt die Zählerverwaltung (Service meters) Zähler für das Objekt? Dann gelten deren
/// Zähler und Stände statt der eigenen, siehe [`meter_source`].
pub async fn meters_external(db: &impl GenericClient, property_id: i32) -> Result<bool, AppError> {
    if !readable(db, "meters", "meters").await? {
        return Ok(false);
    }
    match db
        .query_one(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM meters.meters m WHERE property_id = $1 AND {BILLED})"
            ),
            &[&property_id],
        )
        .await
    {
        Ok(row) => Ok(row.get(0)),
        Err(error) if is_missing_access(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Zähler, die der Mieter selbst mit dem Versorger abrechnet, zählen hier nicht. Die Spalte über
/// to_jsonb, sie kam erst mit einer späteren Version von meters.
const BILLED: &str = "NOT coalesce((to_jsonb(m) ->> 'own_contract')::boolean, false)";

/// Anzahl der Zähler je Objekt, die für die Abrechnung gelten, siehe [`meter_source`]
pub async fn meter_counts(db: &impl GenericClient) -> Result<BTreeMap<i32, i64>, AppError> {
    let mut counts = BTreeMap::new();
    let mut tables = vec!["operating_costs.meters".to_owned()];
    if readable(db, "meters", "meters").await? {
        tables.push(format!("meters.meters m WHERE {BILLED}"));
    }
    for table in tables {
        let sql = format!("SELECT property_id, count(*) FROM {table} GROUP BY property_id");
        for row in &db.query(&sql, &[]).await? {
            counts.insert(row.get(0), row.get(1));
        }
    }
    Ok(counts)
}

/// Zähler des Objekts in der Zählerverwaltung, leer ohne Leserolle. `billed`: ohne die, die der
/// Mieter selbst mit dem Versorger abrechnet.
pub async fn service_meters(
    db: &impl GenericClient,
    property_id: i32,
    billed: bool,
) -> Result<Vec<MeterRow>, AppError> {
    if !readable(db, "meters", "meters").await? {
        return Ok(Vec::new());
    }
    let rows = match db
        .query(
            &format!(
                "SELECT id, unit_id, kind, name, number, to_char(installed, 'YYYY-MM-DD'),
                        to_char(removed, 'YYYY-MM-DD'), note, derived
                 FROM meters.meters m WHERE property_id = $1 AND (NOT $2 OR {BILLED})
                 ORDER BY unit_id NULLS LAST, kind, installed NULLS FIRST, name, id"
            ),
            &[&property_id, &billed],
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_missing_access(&error) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(rows
        .iter()
        .map(|row| MeterRow {
            id: row.get(0),
            unit_id: row.get(1),
            kind: row.get(2),
            name: row.get(3),
            number: row.get(4),
            installed: date(row, 5),
            removed: date(row, 6),
            note: row.get(7),
            derived: row.get(8),
        })
        .collect())
}

/// Hat die Zählerverwaltung Zähler für das Objekt, gelten deren Zähler und Stände
/// (abgelesen, zu Stichtagen geschätzt und berechnet), sonst die eigenen. Fehlt die Leserolle
/// `meters_reader` noch, gelten die eigenen.
pub async fn meter_source(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<MeterSource, AppError> {
    let meters = service_meters(db, property_id, true).await?;
    if meters.is_empty() {
        return Ok(MeterSource {
            meters: self::meters(db, property_id).await?,
            readings: readings(db, property_id).await?,
            external: false,
        });
    }
    let rows = db
        .query(
            "SELECT r.meter_id, to_char(r.read_on, 'YYYY-MM-DD'), round(r.value * 100)::bigint,
                    r.source = 'estimated'
             FROM meters.readings r JOIN meters.meters m ON m.id = r.meter_id
             WHERE m.property_id = $1 ORDER BY r.read_on, r.meter_id",
            &[&property_id],
        )
        .await?;
    let readings = rows
        .iter()
        .map(|row| {
            Ok(calc::Reading {
                meter_id: row.get(0),
                date: required_date(row, 1)?,
                value: row.get(2),
                estimated: row.get(3),
            })
        })
        .collect::<Result<_, AppError>>()?;
    Ok(MeterSource {
        meters,
        readings,
        external: true,
    })
}

// Kategorien und Umsätze

#[derive(Clone, Debug)]
pub struct Category {
    pub id: i32,
    pub name: String,
    pub property: String,
    pub cost_type: Option<i16>,
    /// Schlüssel des Zwecks in category-rules, z. B. operating_cost oder maintenance
    pub purpose: String,
    pub purpose_name: String,
}

impl Category {
    /// Betriebskosten-Kategorie dieses Objekts oder ohne Objekt
    pub fn belongs_to(&self, property: &str) -> bool {
        self.purpose == "operating_cost"
            && (self.property.is_empty() || self.property.to_lowercase() == property.to_lowercase())
    }

    pub fn label(&self) -> String {
        if self.property.is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.name, self.property)
        }
    }
}

/// Kategorien mit Zweck Betriebskosten für das Objekt oder ohne Objekt. `None` ohne Leserecht.
/// Die Kostenart Abrechnung fehlt: Nach- und Rückzahlungen sind selbst keine Kosten.
pub async fn categories(
    db: &impl GenericClient,
    property: &str,
) -> Result<Option<Vec<Category>>, AppError> {
    let purposes = Purposes::load(db).await?;
    let rows = match db
        .query(
            "SELECT id, name, coalesce(property, ''), cost_type, purpose FROM rules.categories
             WHERE purpose = 'operating_cost' AND cost_type IS DISTINCT FROM $2
               AND (coalesce(property, '') = '' OR lower(property) = lower($1))
             ORDER BY property NULLS FIRST, cost_type NULLS LAST, name",
            &[&property, &SETTLEMENT],
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_missing_access(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(
        rows.iter()
            .map(|row| Category {
                id: row.get(0),
                name: row.get(1),
                property: row.get(2),
                cost_type: row.get(3),
                purpose: row.get(4),
                purpose_name: purposes.name(row.get(4)).to_owned(),
            })
            .collect(),
    ))
}

/// Alle Kategorien außer Mieteingängen und Abrechnungen, für die Zuordnung zu Kostenpositionen: zuerst die
/// Betriebskosten, dann nach Prio des Zwecks und Name. `None` ohne Leserecht.
pub async fn all_categories(db: &impl GenericClient) -> Result<Option<Vec<Category>>, AppError> {
    let purposes = Purposes::load(db).await?;
    let rows = match db
        .query(
            "SELECT id, name, coalesce(property, ''), cost_type, purpose FROM rules.categories
             WHERE purpose <> 'rent' AND cost_type IS DISTINCT FROM $2
             ORDER BY purpose <> 'operating_cost', array_position($1::text[], purpose),
                      cost_type NULLS LAST, name, property NULLS FIRST",
            &[&purposes.codes(), &SETTLEMENT],
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_missing_access(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(
        rows.iter()
            .map(|row| Category {
                id: row.get(0),
                name: row.get(1),
                property: row.get(2),
                cost_type: row.get(3),
                purpose: row.get(4),
                purpose_name: purposes.name(row.get(4)).to_owned(),
            })
            .collect(),
    ))
}

#[derive(Clone, Debug)]
pub struct Transaction {
    pub id: i64,
    pub date: Date,
    /// Ausgang negativ
    pub amount: i64,
    pub counterparty: String,
    pub description: String,
    pub category_id: i32,
}

impl Transaction {
    pub fn key(&self) -> String {
        transaction_key(self.id, 0)
    }
}

/// "123" für einen ganzen Umsatz, "123-2" für den zweiten Teil. Teile gibt es nur noch in
/// Belegen aus der Zeit des Service receipts.
pub fn transaction_key(id: i64, part: i16) -> String {
    if part == 0 {
        id.to_string()
    } else {
        format!("{id}-{part}")
    }
}

/// "123" → (123, 0), "123-2" → (123, 2)
pub fn parse_transaction_key(key: &str) -> Option<(i64, i16)> {
    let key = key.trim();
    match key.split_once('-') {
        Some((id, part)) => Some((id.parse().ok()?, part.parse().ok().filter(|p| *p > 0)?)),
        None => Some((key.parse().ok()?, 0)),
    }
}

/// Umsätze mit ihrer Kategorie
const CANDIDATES: &str = "
    SELECT t.id, t.booking_date, round(t.amount * 100)::bigint AS cents,
           coalesce(t.counterparty_name, '') AS counterparty, t.description,
           a.category_id
    FROM categorization.assignments a
    JOIN bank.transactions t ON t.id = a.transaction_id";

fn transaction_from(row: &tokio_postgres::Row) -> Result<Transaction, AppError> {
    Ok(Transaction {
        id: row.get(0),
        date: required_date(row, 1)?,
        amount: row.get(2),
        counterparty: row.get(3),
        description: row.get(4),
        category_id: row.get(5),
    })
}

/// Umsätze der Kategorien im Zeitraum, die noch kein Beleg sind. `ignored` wählt die
/// ignorierten statt der offenen. `None` ohne Leserecht.
pub async fn transactions(
    db: &impl GenericClient,
    category_ids: &[i32],
    from: Date,
    to: Date,
    ignored: bool,
) -> Result<Option<Vec<Transaction>>, AppError> {
    let sql = format!(
        "SELECT x.id, to_char(x.booking_date, 'YYYY-MM-DD'), x.cents, x.counterparty,
                x.description, x.category_id
         FROM ({CANDIDATES}) x
         WHERE x.category_id = ANY($1)
           AND x.booking_date BETWEEN $2::text::date AND $3::text::date
           AND NOT EXISTS (SELECT FROM operating_costs.costs c WHERE c.transaction_id = x.id)
           AND EXISTS (SELECT FROM operating_costs.ignored_transactions i
                       WHERE i.transaction_id = x.id AND i.part = 0) = $4
         ORDER BY x.booking_date DESC, x.id DESC
         LIMIT 300"
    );
    let rows = match db
        .query(&sql, &[&category_ids, &from.iso(), &to.iso(), &ignored])
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_missing_access(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(
        rows.iter()
            .map(transaction_from)
            .collect::<Result<Vec<_>, _>>()?,
    ))
}

/// Buchungstag und Empfänger je Umsatz, `None` ohne Leserecht
pub async fn bookings(
    db: &impl GenericClient,
    ids: &[i64],
) -> Result<Option<BTreeMap<i64, (Date, String)>>, AppError> {
    let rows = match db
        .query(
            "SELECT id, to_char(booking_date, 'YYYY-MM-DD'), coalesce(counterparty_name, '')
             FROM bank.transactions WHERE id = ANY($1)",
            &[&ids],
        )
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_missing_access(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bookings = BTreeMap::new();
    for row in &rows {
        bookings.insert(row.get(0), (required_date(row, 1)?, row.get(2)));
    }
    Ok(Some(bookings))
}

/// Der ganze Umsatz über seinen Schlüssel. Für Teile ("123-2", nur noch in alten Belegen) `None`.
pub async fn transaction(
    db: &impl GenericClient,
    key: &str,
) -> Result<Option<Transaction>, AppError> {
    let Some((id, 0)) = parse_transaction_key(key) else {
        return Ok(None);
    };
    let sql = "SELECT t.id, to_char(t.booking_date, 'YYYY-MM-DD'),
                round(t.amount * 100)::bigint, coalesce(t.counterparty_name, ''), t.description,
                coalesce(a.category_id, 0)
         FROM bank.transactions t
         LEFT JOIN categorization.assignments a ON a.transaction_id = t.id
         WHERE t.id = $1";
    let row = match db.query_opt(sql, &[&id]).await {
        Ok(row) => row,
        Err(error) if is_missing_access(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    row.as_ref().map(transaction_from).transpose()
}

// Absender aus rent-letters

#[derive(Clone, Default)]
pub struct Sender {
    pub name: String,
    pub street: String,
    pub postal_code: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub iban: String,
    pub bank: String,
    pub signature: String,
    pub plural: bool,
}

impl Sender {
    pub fn is_complete(&self) -> bool {
        [&self.name, &self.street, &self.postal_code, &self.city]
            .iter()
            .all(|value| !value.trim().is_empty())
    }

    pub fn context(&self) -> serde_json::Value {
        let signature = if self.signature.trim().is_empty() {
            &self.name
        } else {
            &self.signature
        };
        serde_json::json!({
            "name": self.name,
            "strasse": self.street,
            "plz": self.postal_code,
            "ort": self.city,
            "telefon": self.phone,
            "email": self.email,
            "iban": self.iban,
            "bank": self.bank,
            "unterschrift": signature,
            "mehrere": self.plural,
        })
    }
}

/// Der Absender, den rent-letters unter /objekte/schreiben/absender pflegt. Ohne Leserecht leer.
pub async fn sender(db: &impl GenericClient) -> Result<Sender, AppError> {
    if !readable(db, "rent_letters", "sender").await? {
        return Ok(Sender::default());
    }
    let row = match db
        .query_opt(
            "SELECT name, street, postal_code, city, phone, email, iban, bank, signature, plural
             FROM rent_letters.sender",
            &[],
        )
        .await
    {
        Ok(row) => row,
        Err(error) if is_missing_access(&error) => return Ok(Sender::default()),
        Err(error) => return Err(error.into()),
    };
    Ok(row.map_or_else(Sender::default, |row| Sender {
        name: row.get(0),
        street: row.get(1),
        postal_code: row.get(2),
        city: row.get(3),
        phone: row.get(4),
        email: row.get(5),
        iban: row.get(6),
        bank: row.get(7),
        signature: row.get(8),
        plural: row.get(9),
    }))
}

// Abrechnungen und Schreiben

/// Einstellungen einer Abrechnung, als Text wie im Formular
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    /// Hinweis an alle, z. B. „Zur Information: …“
    pub hinweis: String,
    pub text_nachzahlung: String,
    pub text_guthaben: String,
    pub gruss: String,
    /// Dieselben Texte für englische Schreiben
    pub hinweis_en: String,
    pub text_nachzahlung_en: String,
    pub text_guthaben_en: String,
    pub gruss_en: String,
    /// Dieselben Texte für persönliche Schreiben mit „du“ und „ihr“. Ohne eigenen Hinweis gilt
    /// der allgemeine, der Gruß ist derselbe.
    pub hinweis_du: String,
    pub text_nachzahlung_du: String,
    pub text_guthaben_du: String,
    pub hinweis_ihr: String,
    pub text_nachzahlung_ihr: String,
    pub text_guthaben_ihr: String,
    /// Nachzahlung, ab der eine höhere Vorauszahlung vorgeschlagen wird
    pub schwelle: String,
    /// Die Erhöhung wird auf ein Vielfaches davon abgerundet
    pub rundung: String,
    /// "ja": Einzelbelege im Schreiben aufführen
    pub einzelbelege: String,
    /// "ja": Steuerbescheinigung (§ 35a EStG) beilegen, "nein" abgewählt, leer bei Abrechnungen
    /// von vorher
    pub bescheinigung: String,
}

impl Settings {
    pub fn defaults() -> Self {
        Self {
            hinweis: String::new(),
            text_nachzahlung: "Bitte überweisen Sie den Betrag innerhalb von 14 Tagen auf das \
                               Ihnen bekannte Mietkonto."
                .into(),
            text_guthaben: "Bitte teilen Sie mir Ihre aktuelle Kontonummer mit, damit ich die \
                            Rückzahlung veranlassen kann."
                .into(),
            gruss: "Viele Grüße".into(),
            schwelle: "120,00".into(),
            rundung: "5,00".into(),
            einzelbelege: String::new(),
            bescheinigung: "ja".into(),
            ..Self::default()
        }
        .with_defaults()
    }

    /// Füllt leere englische und persönliche Texte, auch bei Abrechnungen von davor
    pub fn with_defaults(mut self) -> Self {
        let fill = |text: &mut String, default: &str| {
            if text.trim().is_empty() {
                *text = default.to_owned();
            }
        };
        fill(
            &mut self.text_nachzahlung_en,
            "Please transfer the amount within 14 days to the rent account known to you.",
        );
        fill(
            &mut self.text_guthaben_en,
            "Please let me know your current account details so that I can arrange the refund.",
        );
        fill(&mut self.gruss_en, "Kind regards");
        fill(
            &mut self.text_nachzahlung_du,
            "Bitte überweise den Betrag innerhalb von 14 Tagen auf das dir bekannte Mietkonto.",
        );
        fill(
            &mut self.text_guthaben_du,
            "Bitte teile mir deine aktuelle Kontonummer mit, damit ich die Rückzahlung \
             veranlassen kann.",
        );
        fill(
            &mut self.text_nachzahlung_ihr,
            "Bitte überweist den Betrag innerhalb von 14 Tagen auf das euch bekannte Mietkonto.",
        );
        fill(
            &mut self.text_guthaben_ihr,
            "Bitte teilt mir eure aktuelle Kontonummer mit, damit ich die Rückzahlung \
             veranlassen kann.",
        );
        self
    }

    /// Texte in Sprache und Ansprache des Schreibens: (Hinweis, Nachzahlung, Guthaben, Gruß)
    pub fn texts(&self, language: &str, tone: Tone) -> (&str, &str, &str, &str) {
        if language == "en" {
            return (
                &self.hinweis_en,
                &self.text_nachzahlung_en,
                &self.text_guthaben_en,
                &self.gruss_en,
            );
        }
        let note = tone.pick(&self.hinweis, &self.hinweis_du, &self.hinweis_ihr);
        (
            if note.trim().is_empty() {
                &self.hinweis
            } else {
                note
            },
            tone.pick(
                &self.text_nachzahlung,
                &self.text_nachzahlung_du,
                &self.text_nachzahlung_ihr,
            ),
            tone.pick(
                &self.text_guthaben,
                &self.text_guthaben_du,
                &self.text_guthaben_ihr,
            ),
            &self.gruss,
        )
    }

    pub fn threshold(&self) -> i64 {
        crate::format::parse_amount(&self.schwelle, false)
            .ok()
            .flatten()
            .unwrap_or(12_000)
    }

    pub fn step(&self) -> i64 {
        crate::format::parse_amount(&self.rundung, false)
            .ok()
            .flatten()
            .filter(|step| *step > 0)
            .unwrap_or(500)
    }
}

/// Einzelbeträge des Leerstands: "<Einheit>/<erster Tag>" → Position (ID als Text) → Betrag
pub type VacancyDirect = BTreeMap<String, BTreeMap<String, String>>;

/// Schlüssel eines Leerstands in `VacancyDirect`
pub fn vacancy_key(unit_id: i32, from: Date) -> String {
    format!("{unit_id}/{}", from.iso())
}

pub fn parse_vacancy_key(key: &str) -> Option<(i32, Date)> {
    let (unit, from) = key.split_once('/')?;
    Some((unit.parse().ok()?, Date::parse(from)?))
}

#[derive(Clone, Debug)]
pub struct Statement {
    pub id: i32,
    pub property_id: i32,
    pub from: Date,
    pub to: Date,
    pub letter_date: Date,
    pub unit_ids: Vec<i32>,
    pub settings: Settings,
    pub vacancy_direct: VacancyDirect,
    pub co2: co2::Input,
}

impl Statement {
    /// Ende der Frist nach § 556 Abs. 3 BGB: zwölf Monate nach Ende des Zeitraums
    pub fn deadline(&self) -> Date {
        self.to.add_days(1).add_months(12).add_days(-1)
    }

    pub fn period(&self) -> String {
        format!("{} – {}", self.from, self.to)
    }
}

const STATEMENT_COLUMNS: &str = "id, property_id, to_char(period_from, 'YYYY-MM-DD'),
    to_char(period_to, 'YYYY-MM-DD'), to_char(letter_date, 'YYYY-MM-DD'), unit_ids, settings,
    vacancy_direct, co2";

fn statement_from(row: &Row) -> Result<Statement, AppError> {
    Ok(Statement {
        id: row.get(0),
        property_id: row.get(1),
        from: required_date(row, 2)?,
        to: required_date(row, 3)?,
        letter_date: required_date(row, 4)?,
        unit_ids: row.get(5),
        settings: serde_json::from_value::<Settings>(row.get(6))
            .unwrap_or_default()
            .with_defaults(),
        vacancy_direct: serde_json::from_value(row.get(7)).unwrap_or_default(),
        co2: serde_json::from_value(row.get(8)).unwrap_or_default(),
    })
}

pub async fn statement(db: &impl GenericClient, id: i32) -> Result<Statement, AppError> {
    let row = db
        .query_opt(
            &format!("SELECT {STATEMENT_COLUMNS} FROM operating_costs.statements WHERE id = $1"),
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    statement_from(&row)
}

/// Abrechnungen eines Objekts oder aller, neueste zuerst
pub async fn statements(
    db: &impl GenericClient,
    property_id: Option<i32>,
) -> Result<Vec<Statement>, AppError> {
    let rows = db
        .query(
            &format!(
                "SELECT {STATEMENT_COLUMNS} FROM operating_costs.statements
                 WHERE $1::integer IS NULL OR property_id = $1
                 ORDER BY period_from DESC, id DESC"
            ),
            &[&property_id],
        )
        .await?;
    rows.iter().map(statement_from).collect()
}

/// Eingaben je Mietverhältnis, als Text wie im Formular
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct LetterInput {
    pub empfaenger: String,
    pub anrede: String,
    /// Einzelbeträge je Kostenposition (ID als Text)
    pub direkt: BTreeMap<String, String>,
    /// Abweichende Summe der Vorauszahlungen, leer = laut Sollmieten
    pub vorauszahlungen: String,
    pub vorauszahlungen_text: String,
    /// "auto" (Vorschlag ab der Schwelle), "nein" oder "betrag"
    pub anpassung: String,
    pub neue_vorauszahlung: String,
    /// Monat JJJJ-MM, leer = Monat nach dem Datum des Schreibens
    pub neue_ab: String,
    /// Neue Vorauszahlung beim Erzeugen in der Eingangskontrolle eintragen: "nein" nur, wenn
    /// ausdrücklich abgewählt, sonst ja (siehe [`LetterInput::records`])
    pub hinterlegen: String,
    pub zusatz: String,
    /// "de" oder "en", leer = Sprache des Mietverhältnisses
    pub sprache: String,
    /// Ansprache: "sie", "du" oder "ihr". Leer bei Schreiben von früher, die alle „Sie“ sagen
    pub ansprache: String,
}

impl LetterInput {
    /// Neue Vorauszahlung beim Erzeugen eintragen? Vorgabe ja, auch für importierte Schreiben.
    pub fn records(&self) -> bool {
        self.hinterlegen.trim() != "nein"
    }

    pub fn tone(&self) -> Tone {
        Tone::parse(&self.ansprache)
    }
}

#[derive(Clone, Debug)]
pub struct LetterRow {
    pub id: i32,
    pub statement_id: i32,
    pub contract_id: i32,
    pub inputs: LetterInput,
    pub context: Option<serde_json::Value>,
    pub tenant: String,
    pub new_prepayment: Option<i64>,
    pub new_from: Option<Date>,
    pub file: String,
    /// "10.07.2026 14:03"
    pub generated: Option<String>,
    pub recorded: bool,
    /// Zuletzt per Mail verschickt am (TT.MM.JJJJ, leer = nie) an
    pub mailed_on: String,
    pub mailed_to: String,
    /// Auf anderem Weg verschickt am
    pub posted_on: Option<Date>,
}

impl LetterRow {
    pub fn is_sent(&self) -> bool {
        !self.mailed_on.is_empty() || self.posted_on.is_some()
    }
}

const LETTER_COLUMNS: &str = "id, statement_id, contract_id, inputs, context, tenant,
    round(new_prepayment * 100)::bigint,
    to_char(new_prepayment_from, 'YYYY-MM-DD'), file,
    to_char(generated_at AT TIME ZONE 'Europe/Berlin', 'DD.MM.YYYY HH24:MI'), recorded,
    coalesce(to_char(mailed_at AT TIME ZONE 'Europe/Berlin', 'DD.MM.YYYY'), ''), mailed_to,
    to_char(posted_on, 'YYYY-MM-DD')";

fn letter_from(row: &Row) -> LetterRow {
    LetterRow {
        id: row.get(0),
        statement_id: row.get(1),
        contract_id: row.get(2),
        inputs: serde_json::from_value(row.get(3)).unwrap_or_default(),
        context: row.get(4),
        tenant: row.get(5),
        new_prepayment: row.get(6),
        new_from: date(row, 7),
        file: row.get(8),
        generated: row.get(9),
        recorded: row.get(10),
        mailed_on: row.get(11),
        mailed_to: row.get(12),
        posted_on: date(row, 13),
    }
}

pub async fn letters(
    db: &impl GenericClient,
    statement_id: i32,
) -> Result<Vec<LetterRow>, AppError> {
    let rows = db
        .query(
            &format!(
                "SELECT {LETTER_COLUMNS} FROM operating_costs.letters
                 WHERE statement_id = $1 ORDER BY id"
            ),
            &[&statement_id],
        )
        .await?;
    Ok(rows.iter().map(letter_from).collect())
}

pub async fn letter(db: &impl GenericClient, id: i32) -> Result<LetterRow, AppError> {
    let row = db
        .query_opt(
            &format!("SELECT {LETTER_COLUMNS} FROM operating_costs.letters WHERE id = $1"),
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(letter_from(&row))
}

/// Anschrift im letzten Schreiben an ein Mietverhältnis
pub struct LastAddress {
    pub recipient: String,
    pub greeting: String,
    /// "de" oder "en"
    pub language: String,
    pub tone: Tone,
}

/// Empfänger, Anrede, Sprache und Ansprache des letzten Schreibens an das Mietverhältnis: zuerst
/// eine frühere Abrechnung, sonst ein Mietanpassungsschreiben aus rent-letters
pub async fn last_address(
    db: &impl GenericClient,
    contract_id: i32,
) -> Result<Option<LastAddress>, AppError> {
    let row = |row: tokio_postgres::Row| LastAddress {
        recipient: row.get(0),
        greeting: row.get::<_, Option<String>>(1).unwrap_or_default(),
        language: row.get(2),
        tone: Tone::parse(row.get::<_, Option<&str>>(3).unwrap_or_default()),
    };
    let own = db
        .query_opt(
            "SELECT inputs->>'empfaenger', inputs->>'anrede',
                    coalesce(nullif(inputs->>'sprache', ''), 'de'), inputs->>'ansprache'
             FROM operating_costs.letters
             WHERE contract_id = $1 AND coalesce(inputs->>'empfaenger', '') <> ''
             ORDER BY id DESC LIMIT 1",
            &[&contract_id],
        )
        .await?;
    if let Some(own) = own {
        return Ok(Some(row(own)));
    }
    if !readable(db, "rent_letters", "letters").await? {
        return Ok(None);
    }
    match db
        .query_opt(
            "SELECT inputs->>'empfaenger', inputs->>'anrede',
                    coalesce(nullif(inputs->>'sprache', ''), 'de'), inputs->>'ansprache'
             FROM rent_letters.letters
             WHERE contract_id = $1 AND coalesce(inputs->>'empfaenger', '') <> ''
             ORDER BY id DESC LIMIT 1",
            &[&contract_id],
        )
        .await
    {
        Ok(found) => Ok(found.map(row)),
        Err(error) if is_missing_access(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod billing_tests {
    use super::*;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn property(start: u32, months: u32) -> Property {
        Property {
            id: 1,
            name: String::new(),
            street: String::new(),
            postal_code: String::new(),
            city: String::new(),
            billing_start: start,
            billing_months: months,
            sold_on: None,
        }
    }

    #[test]
    fn standard_periods() {
        let calendar = property(1, 12);
        assert_eq!(
            calendar.last_complete_period(d("2026-12-17")),
            (d("2025-01-01"), d("2025-12-31"))
        );
        let july = property(7, 12);
        assert_eq!(
            july.period_containing(d("2026-03-10")),
            (d("2025-07-01"), d("2026-06-30"))
        );
        assert_eq!(
            july.last_complete_period(d("2026-12-17")),
            (d("2025-07-01"), d("2026-06-30"))
        );
        // Nach einer abweichenden Abrechnung zurück ins Raster
        assert_eq!(
            july.period_after(d("2026-02-28")),
            (d("2026-03-01"), d("2026-06-30"))
        );
        let halves = property(4, 6);
        assert_eq!(
            halves.period_containing(d("2026-02-01")),
            (d("2025-10-01"), d("2026-03-31"))
        );
    }
}
