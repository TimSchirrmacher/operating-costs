//! Abrechnungen: Zeitraum und Einheiten festlegen, Ergebnis prüfen, Einzelbeträge eintragen,
//! alle Schreiben erzeugen und als ein PDF ausgeben

use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Redirect},
};
use common::tone::{Tone, general_greeting};
use serde::Deserialize;
use tokio_postgres::GenericClient;

use super::{
    BASE, ConfirmForm, Fields, NoticeQuery, PostedForm, field, optional_date, parse_date, quantity,
    redirect_with,
};
use crate::{
    calc::Key,
    co2,
    compare::{self, Previous},
    date::Date,
    exchange::{Cell, Table},
    filters,
    format::{decimal, euro, parse_amount},
    labor::{self, Kind},
    model::{self, LetterInput, LetterRow, Property, Settings, Statement, UnitRow},
    payment,
    statement::{self, View},
    store::slug,
    web::{AppError, PageResult, Shared, render},
};

pub struct Choice {
    pub value: String,
    pub label: String,
}

pub struct UnitChoice {
    pub id: i32,
    pub name: String,
    pub kind: &'static str,
    pub area: String,
    pub checked: bool,
}

/// Eingaben des Formulars, wie eingegeben
#[derive(Default)]
struct StatementForm {
    property: String,
    from: String,
    to: String,
    letter_date: String,
    units: Vec<i32>,
    settings: Settings,
}

struct ValidStatement {
    property_id: i32,
    from: Date,
    to: Date,
    letter_date: Date,
    unit_ids: Vec<i32>,
    settings: Settings,
}

impl StatementForm {
    fn from_fields(fields: &Fields) -> Self {
        let text = |name: &str| field(fields, name).trim().to_owned();
        Self {
            property: text("objekt"),
            from: text("von"),
            to: text("bis"),
            letter_date: text("datum"),
            units: fields
                .iter()
                .filter(|(key, _)| key == "einheit")
                .filter_map(|(_, value)| value.parse().ok())
                .collect(),
            settings: Settings {
                hinweis: text("hinweis"),
                text_nachzahlung: text("text_nachzahlung"),
                text_guthaben: text("text_guthaben"),
                gruss: text("gruss"),
                hinweis_en: text("hinweis_en"),
                text_nachzahlung_en: text("text_nachzahlung_en"),
                text_guthaben_en: text("text_guthaben_en"),
                gruss_en: text("gruss_en"),
                hinweis_du: text("hinweis_du"),
                text_nachzahlung_du: text("text_nachzahlung_du"),
                text_guthaben_du: text("text_guthaben_du"),
                hinweis_ihr: text("hinweis_ihr"),
                text_nachzahlung_ihr: text("text_nachzahlung_ihr"),
                text_guthaben_ihr: text("text_guthaben_ihr"),
                schwelle: text("schwelle"),
                rundung: text("rundung"),
                einzelbelege: text("einzelbelege"),
                bescheinigung: text("bescheinigung"),
            },
        }
    }

    fn from_statement(statement: &Statement) -> Self {
        Self {
            property: statement.property_id.to_string(),
            from: statement.from.iso_month(),
            to: statement.to.iso_month(),
            letter_date: statement.letter_date.iso(),
            units: statement.unit_ids.clone(),
            settings: statement.settings.clone(),
        }
    }

    fn validate(&self, units: &[UnitRow]) -> Result<ValidStatement, Vec<String>> {
        let mut errors = Vec::new();
        let property_id = self.property.parse().ok();
        if property_id.is_none() {
            errors.push("Bitte das Objekt wählen.".into());
        }
        let from = Date::parse_month(&self.from);
        let to = Date::parse_month(&self.to).map(Date::last_of_month);
        match (from, to) {
            (None, _) => errors.push("Bitte den ersten Monat des Zeitraums angeben.".into()),
            (_, None) => errors.push("Bitte den letzten Monat des Zeitraums angeben.".into()),
            (Some(from), Some(to)) if to < from => {
                errors.push("Der Zeitraum endet vor seinem Anfang.".into());
            }
            (Some(from), Some(to)) if from.months_until(to.add_days(1)) > 12 => {
                errors.push(
                    "Der Zeitraum darf höchstens zwölf Monate lang sein (§ 556 Abs. 3 BGB).".into(),
                );
            }
            _ => {}
        }
        let letter_date = parse_date(&self.letter_date, "Datum der Schreiben")
            .map_err(|e| errors.push(e))
            .ok();
        if let (Some(date), Some(to)) = (letter_date, to)
            && date <= to
        {
            errors
                .push("Die Schreiben können erst nach dem Ende des Zeitraums datiert sein.".into());
        }
        let unit_ids: Vec<i32> = units
            .iter()
            .filter(|u| self.units.contains(&u.id))
            .map(|u| u.id)
            .collect();
        if unit_ids.is_empty() {
            errors.push("Bitte mindestens eine Einheit wählen.".into());
        }
        for (label, text) in [
            ("Schwelle", &self.settings.schwelle),
            ("Rundung", &self.settings.rundung),
        ] {
            if let Err(message) = parse_amount(text, false) {
                errors.push(format!("{label}: {message}"));
            }
        }
        match (property_id, from, to, letter_date) {
            (Some(property_id), Some(from), Some(to), Some(letter_date)) if errors.is_empty() => {
                Ok(ValidStatement {
                    property_id,
                    from,
                    to,
                    letter_date,
                    unit_ids,
                    settings: self.settings.clone(),
                })
            }
            _ => Err(errors),
        }
    }
}

#[derive(Template)]
#[template(path = "statement_form.html")]
struct FormPage {
    nav: &'static str,
    errors: Vec<String>,
    id: Option<i32>,
    properties: Vec<Choice>,
    property: Option<Property>,
    form: StatementForm,
    units: Vec<UnitChoice>,
    action: String,
    back: String,
    has_letters: bool,
}

async fn form_page(
    db: &impl GenericClient,
    id: Option<i32>,
    form: StatementForm,
    errors: Vec<String>,
) -> PageResult {
    let properties = model::properties(db).await?;
    let property = form
        .property
        .parse::<i32>()
        .ok()
        .and_then(|pid| properties.iter().find(|p| p.id == pid).cloned());
    let units = match &property {
        Some(property) => model::units(db, property.id).await?,
        None => Vec::new(),
    };
    let has_letters = match id {
        Some(id) => !model::letters(db, id).await?.is_empty(),
        None => false,
    };
    render(&FormPage {
        nav: "nebenkosten",
        errors,
        action: match id {
            Some(id) => format!("{BASE}/abrechnungen/{id}/einstellungen"),
            None => format!("{BASE}/abrechnungen/neu"),
        },
        back: match id {
            Some(id) => format!("{BASE}/abrechnungen/{id}"),
            None => format!("{BASE}/"),
        },
        id,
        properties: properties
            .iter()
            .map(|p| Choice {
                value: p.id.to_string(),
                label: p.name.clone(),
            })
            .collect(),
        units: units
            .iter()
            .map(|u| UnitChoice {
                id: u.id,
                name: u.name.clone(),
                kind: u.kind_label(),
                area: quantity(u.area),
                checked: form.units.contains(&u.id),
            })
            .collect(),
        property,
        form,
        has_letters,
    })
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewQuery {
    pub objekt: String,
}

/// Neue Abrechnung: schließt an die letzte des Objekts an, sonst der letzte abgelaufene
/// Zeitraum. Beide folgen dem Standard-Abrechnungszeitraum des Objekts aus den Stammdaten.
pub async fn new_form(State(state): State<Shared>, Query(query): Query<NewQuery>) -> PageResult {
    let db = state.db().await?;
    let mut form = StatementForm {
        property: query.objekt.clone(),
        settings: Settings::defaults(),
        ..StatementForm::default()
    };
    let today = model::today(&**db).await?;
    form.letter_date = today.iso();
    let mut errors = Vec::new();
    if let Ok(property_id) = query.objekt.parse::<i32>() {
        let units = model::units(&**db, property_id).await?;
        let property = model::property(&**db, property_id).await?;
        let last = model::statements(&**db, Some(property_id))
            .await?
            .into_iter()
            .next();
        let (from, to) = match &last {
            Some(last) => property.period_after(last.to),
            None => property.last_complete_period(today),
        };
        if let Some(sold) = property.sold_on.filter(|sold| to >= *sold) {
            errors.push(format!(
                "Das Objekt ist zum {sold} verkauft. Den Zeitraum, der dann läuft, rechnet der \
                 Käufer ab."
            ));
        }
        form.from = from.iso_month();
        form.to = to.iso_month();
        match last {
            Some(last) => {
                form.units = last.unit_ids;
                form.settings = last.settings;
                form.settings.hinweis.clear();
                if form.settings.bescheinigung.is_empty() {
                    form.settings.bescheinigung = "ja".into();
                }
            }
            None => {
                form.units = units
                    .iter()
                    .filter(|u| u.is_default())
                    .map(|u| u.id)
                    .collect()
            }
        }
    }
    form_page(&**db, None, form, errors).await
}

fn unique_violation(error: &tokio_postgres::Error) -> bool {
    error.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)
}

pub async fn create(State(state): State<Shared>, Form(fields): Form<Fields>) -> PageResult {
    let db = state.db().await?;
    let form = StatementForm::from_fields(&fields);
    // Nur das Objekt gewählt: Formular mit dessen Einheiten und Vorschlägen
    if field(&fields, "weiter") == "objekt" {
        return Ok(
            Redirect::to(&format!("{BASE}/abrechnungen/neu?objekt={}", form.property))
                .into_response(),
        );
    }
    let property_id = form.property.parse::<i32>().unwrap_or(0);
    let units = match model::units(&**db, property_id).await {
        Ok(units) => units,
        Err(AppError::NotFound) => Vec::new(),
        Err(error) => return Err(error),
    };
    let valid = match form.validate(&units) {
        Ok(valid) => valid,
        Err(errors) => return form_page(&**db, None, form, errors).await,
    };
    model::property(&**db, valid.property_id).await?;
    let result = db
        .query_one(
            "INSERT INTO operating_costs.statements
                 (property_id, period_from, period_to, letter_date, unit_ids, settings)
             VALUES ($1, $2::text::date, $3::text::date, $4::text::date, $5, $6)
             RETURNING id",
            &[
                &valid.property_id,
                &valid.from.iso(),
                &valid.to.iso(),
                &valid.letter_date.iso(),
                &valid.unit_ids,
                &serde_json::to_value(&valid.settings)?,
            ],
        )
        .await;
    let id: i32 = match result {
        Ok(row) => row.get(0),
        Err(error) if unique_violation(&error) => {
            let message =
                "Für das Objekt gibt es schon eine Abrechnung, die in diesem Monat beginnt."
                    .to_owned();
            return form_page(&**db, None, form, vec![message]).await;
        }
        Err(error) => return Err(error.into()),
    };
    let statement = model::statement(&**db, id).await?;
    sync_letters(&state, &**db, &statement, false).await?;
    Ok(redirect_with(
        &format!("{BASE}/abrechnungen/{id}"),
        "Abrechnung angelegt. Bitte das Ergebnis prüfen und fehlende Angaben ergänzen.",
    ))
}

pub async fn edit_form(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    form_page(
        &**db,
        Some(id),
        StatementForm::from_statement(&statement),
        Vec::new(),
    )
    .await
}

pub async fn update(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    let mut form = StatementForm::from_fields(&fields);
    form.property = statement.property_id.to_string();
    let units = model::units(&**db, statement.property_id).await?;
    let valid = match form.validate(&units) {
        Ok(valid) => valid,
        Err(errors) => return form_page(&**db, Some(id), form, errors).await,
    };
    let result = db
        .execute(
            "UPDATE operating_costs.statements SET period_from = $2::text::date,
                 period_to = $3::text::date, letter_date = $4::text::date, unit_ids = $5,
                 settings = $6, updated_at = now()
             WHERE id = $1",
            &[
                &id,
                &valid.from.iso(),
                &valid.to.iso(),
                &valid.letter_date.iso(),
                &valid.unit_ids,
                &serde_json::to_value(&valid.settings)?,
            ],
        )
        .await;
    match result {
        Ok(_) => {}
        Err(error) if unique_violation(&error) => {
            let message =
                "Für das Objekt gibt es schon eine Abrechnung, die in diesem Monat beginnt."
                    .to_owned();
            return form_page(&**db, Some(id), form, vec![message]).await;
        }
        Err(error) => return Err(error.into()),
    }
    let statement = model::statement(&**db, id).await?;
    let removed = sync_letters(&state, &**db, &statement, true).await?;
    let mut notice =
        "Einstellungen gespeichert. Schon erzeugte Schreiben bitte neu erzeugen.".to_owned();
    if removed > 0 {
        notice.push_str(&format!(
            " {removed} Schreiben an Mietverhältnisse außerhalb des Zeitraums entfernt."
        ));
    }
    Ok(redirect_with(&format!("{BASE}/abrechnungen/{id}"), &notice))
}

/// Legt für jedes Mietverhältnis im Zeitraum ein Schreiben an, mit Empfänger und Anrede des
/// letzten Schreibens an diese Mieter. `remove` entfernt Schreiben an Mietverhältnisse, die
/// nicht mehr dazugehören. Gibt deren Zahl zurück.
pub(super) async fn sync_letters(
    state: &Shared,
    db: &impl GenericClient,
    statement: &Statement,
    remove: bool,
) -> Result<u64, AppError> {
    let property = model::property(db, statement.property_id).await?;
    let contracts: Vec<model::ContractRow> = model::statement_contracts(db, statement)
        .await?
        .into_iter()
        .filter(|c| {
            c.calc.start <= statement.to && c.calc.end.is_none_or(|end| end >= statement.from)
        })
        .collect();
    let letters = model::letters(db, statement.id).await?;
    for contract in &contracts {
        if letters.iter().any(|l| l.contract_id == contract.id()) {
            continue;
        }
        let language = contract.language.as_str();
        let people = crate::mail::addressees(db, contract.id()).await?;
        let tone = Tone::of_tenancy(contract.informal, &people, contract.tenant());
        let greeting = if tone.is_personal() {
            tone.greeting(&people, contract.tenant(), language)
        } else {
            general_greeting(language).to_owned()
        };
        let (empfaenger, anrede) = match model::last_address(db, contract.id()).await? {
            // Die Anrede nur in derselben Sprache und Ansprache übernehmen
            Some(last) if last.language == language && last.tone == tone => {
                (last.recipient, last.greeting)
            }
            Some(last) => (last.recipient, greeting),
            None => {
                let place = format!("{} {}", property.postal_code, property.city);
                let lines: Vec<&str> = [contract.tenant(), property.street.trim(), place.trim()]
                    .into_iter()
                    .filter(|line| !line.is_empty())
                    .collect();
                (lines.join("\n"), greeting)
            }
        };
        let inputs = LetterInput {
            empfaenger,
            anrede,
            anpassung: "auto".into(),
            hinterlegen: "ja".into(),
            sprache: language.to_owned(),
            ansprache: tone.code().into(),
            ..LetterInput::default()
        };
        db.execute(
            "INSERT INTO operating_costs.letters (statement_id, contract_id, inputs, tenant)
             VALUES ($1, $2, $3, $4) ON CONFLICT (statement_id, contract_id) DO NOTHING",
            &[
                &statement.id,
                &contract.id(),
                &serde_json::to_value(&inputs)?,
                &contract.tenant(),
            ],
        )
        .await?;
    }
    if !remove {
        return Ok(0);
    }
    let mut removed = 0;
    for letter in letters
        .iter()
        .filter(|l| !contracts.iter().any(|c| c.id() == l.contract_id))
    {
        removed += db
            .execute(
                "DELETE FROM operating_costs.letters WHERE id = $1",
                &[&letter.id],
            )
            .await?;
        crate::mail::discard_letter(db, letter.id).await?;
        if !letter.file.is_empty()
            && let Err(error) = state.files.delete(&letter.file).await
        {
            eprintln!("Dateien {} nicht gelöscht: {error:#}", letter.file);
        }
    }
    Ok(removed)
}

// Seite der Abrechnung

pub struct TotalRow {
    /// Überschrift einer Sammelposition
    pub header: bool,
    /// Unterposition einer Sammelposition
    pub sub: bool,
    pub name: String,
    pub key: String,
    pub cost: String,
    pub quantity: String,
    pub check: String,
    pub tenants: String,
    pub vacancy: String,
    /// Kosten der vorigen Abrechnung und Änderung, leer ohne
    pub before: String,
    pub change: String,
    pub notable: bool,
}

pub struct PartRow {
    pub unit: String,
    pub tenant: String,
    /// "angepasst" (Mietzeit weicht von der Eingangskontrolle ab), "nur hier" oder ""
    pub origin: &'static str,
    pub period: String,
    pub partial: bool,
    pub cost: String,
    pub prepayments: String,
    pub balance: String,
    /// "nach", "gut" oder ""
    pub kind: &'static str,
    pub adjustment: String,
    pub letter_id: Option<i32>,
    pub errors: Vec<String>,
    pub generated: String,
    pub stale: bool,
    /// Neue Vorauszahlung steht in der Eingangskontrolle
    pub recorded: bool,
    /// Neue Vorauszahlung, die noch in die Eingangskontrolle kann, etwa „240,00 € ab 08/2025“
    pub takeover: String,
    /// Mailversand: Tag und Adressen des letzten Versands, leer = nicht per Mail verschickt
    pub mailed_on: String,
    pub mailed_to: String,
    /// Auf anderem Weg verschickt am
    pub posted_on: String,
    pub mail_pending: bool,
    pub mail_failed: bool,
    /// Seite des Entwurfs im Postfach, leer = keiner
    pub mail_draft: String,
    /// Farbe und Text zum Stand der Zahlung
    pub payment: Option<(&'static str, String)>,
}

/// Vorige Abrechnung zum Vergleich
pub struct PreviousView {
    pub id: i32,
    pub period: String,
    /// „183 auf 366 Tage“, leer ohne Umrechnung
    pub scaled: String,
}

/// Aufteilung der CO₂-Kosten: Eingaben und Ergebnis
pub struct Co2View {
    pub fuel: &'static str,
    pub residential: bool,
    pub input: co2::Input,
    /// Beheizte Fläche laut Einheiten
    pub area: String,
    pub facts: Vec<(&'static str, String)>,
}

/// Kostenposition in der Steuerbescheinigung
pub struct LaborRow {
    pub position_id: i32,
    pub name: String,
    /// Noch nicht gespeichert, nur vorgeschlagen
    pub suggested: bool,
    pub kinds: Vec<(&'static str, &'static str, bool)>,
    pub percent: String,
    pub billed: String,
    pub labor: String,
    /// Belege ohne Arbeitskosten
    pub missing: Vec<i32>,
}

pub struct MatrixRow {
    pub name: String,
    pub cells: Vec<String>,
    pub total: String,
}

pub struct DirectColumn {
    pub name: String,
    pub entered: String,
    pub receipts: String,
    pub differs: bool,
}

pub struct DirectRow {
    /// Anfang der Feldnamen: "d<Schreiben>" oder beim Leerstand "v<Einheit>_<erster Tag>"
    pub field: String,
    pub tenant: String,
    pub unit: String,
    pub values: Vec<(i32, String)>,
}

#[derive(Template)]
#[template(path = "statement.html")]
struct Page {
    nav: &'static str,
    notice: String,
    id: i32,
    property: Property,
    period: String,
    letter_date: String,
    days: i64,
    deadline: String,
    deadline_late: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
    sender_missing: bool,
    totals: Vec<TotalRow>,
    sum_cost: String,
    sum_tenants: String,
    sum_vacancy: String,
    sum_before: String,
    sum_change: String,
    parts: Vec<PartRow>,
    sum_balance_back: String,
    sum_balance_refund: String,
    matrix_heads: Vec<String>,
    matrix: Vec<MatrixRow>,
    direct_columns: Vec<DirectColumn>,
    direct_rows: Vec<DirectRow>,
    tenancies: Vec<TenancyView>,
    unit_choices: Vec<Choice>,
    contract_choices: Vec<Choice>,
    ready: usize,
    generated: usize,
    /// Neue Vorauszahlungen, die noch in die Eingangskontrolle sollen
    open_takeovers: usize,
    letters: usize,
    /// Erzeugt, aber noch nicht verschickt
    unsent: usize,
    /// Verschickt, aber noch nicht ganz gezahlt
    open_payments: usize,
    today: String,
    previous: Option<PreviousView>,
    co2: Option<Co2View>,
    labor: Vec<LaborRow>,
    /// Positionen ohne gespeicherte Einordnung
    unsorted: usize,
    certificate: bool,
}

/// Abweichende Mietzeit oder Mietverhältnis nur dieser Abrechnung, für die Seite
pub struct TenancyView {
    pub id: i32,
    pub unit: String,
    pub tenant: String,
    pub period: String,
    pub origin: String,
}

/// "08/2024 – 09/2026" oder "08/2024 – offen"
fn month_range(start: Date, end: Option<Date>) -> String {
    format!(
        "{} – {}",
        start.short_month(),
        end.map_or_else(|| "offen".to_owned(), Date::short_month)
    )
}

fn day_range(start: Date, end: Option<Date>) -> String {
    format!(
        "{} – {}",
        start,
        end.map_or_else(|| "offen".to_owned(), |e| e.to_string())
    )
}

fn signed(balance: i64) -> (&'static str, String) {
    match balance {
        b if b < 0 => ("nach", format!("Nachzahlung {}", euro(-b))),
        b if b > 0 => ("gut", format!("Guthaben {}", euro(b))),
        _ => ("", euro(0)),
    }
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<NoticeQuery>,
) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    sync_letters(&state, &**db, &statement, false).await?;
    // Vor dem Laden abgleichen, damit die Liste den neuesten Mailversand zeigt
    let mails = crate::mail::summaries(&**db, None).await?;
    let view = View::load(&**db, id).await?;
    let payments = payment::payments(&**db).await?;
    let previous = Previous::load(&**db, &view).await?;
    let today = model::today(&**db).await?;
    let outcome = &view.outcome;
    let days = outcome.days;
    // Kosten der vorigen Abrechnung, Änderung und ob sie auffällt
    let compared = |now: i64, before: Option<i64>| {
        let Some(before) = before else {
            return (String::new(), String::new(), false);
        };
        let change = compare::change(now, before);
        let text = match change.percent {
            _ if change.difference == 0 => "gleich".to_owned(),
            None => "neu".to_owned(),
            Some(_) if now == 0 => "entfallen".to_owned(),
            Some(percent) => format!("{:+} %", percent).replace('-', "−"),
        };
        (euro(before), text, change.notable)
    };

    let mut totals = Vec::new();
    let (mut sum_cost, mut sum_tenants, mut sum_vacancy, mut sum_before) = (0, 0, 0, 0);
    for position in &view.positions {
        if view.groups.contains(&position.id) {
            let (mut cost, mut tenants, mut vacancy) = (0, 0, 0);
            for child in view.children(position.id) {
                if let Some(total) = outcome.total(child.id) {
                    cost += total.billed();
                    tenants += total.tenants;
                    vacancy += total.vacancy;
                }
            }
            let unallocated = view.unallocated(position.id);
            let before = previous.as_ref().map(|p| {
                view.children(position.id)
                    .map(|child| p.cost(child.id))
                    .sum()
            });
            let (before, change, _) = compared(cost, before);
            totals.push(TotalRow {
                header: true,
                sub: false,
                name: position.name.clone(),
                key: if unallocated == 0 {
                    "je Beleg aufgeteilt".into()
                } else {
                    format!("je Beleg aufgeteilt, {} nicht umgelegt", euro(unallocated))
                },
                cost: euro(cost),
                quantity: String::new(),
                check: String::new(),
                tenants: euro(tenants),
                vacancy: if vacancy == 0 {
                    String::new()
                } else {
                    euro(vacancy)
                },
                before,
                change,
                notable: false,
            });
            continue;
        }
        let before = previous.as_ref().map(|p| p.cost(position.id));
        let Some(total) = outcome.total(position.id) else {
            continue;
        };
        sum_before += before.unwrap_or(0);
        let (before, change, notable) = compared(total.billed(), before);
        sum_cost += total.billed();
        sum_tenants += total.tenants;
        sum_vacancy += total.vacancy;
        let unit = position.quantity_unit();
        totals.push(TotalRow {
            header: false,
            sub: view.group_of(position).is_some(),
            name: position.name.clone(),
            key: position.key_text(),
            cost: euro(total.billed()),
            quantity: total
                .quantity
                .map(|q| format!("{} {unit}", quantity(Some(q))))
                .unwrap_or_default(),
            check: total
                .main_meter
                .map(|q| format!("Hauptzähler {} {unit}", quantity(Some(q))))
                .unwrap_or_default(),
            tenants: euro(total.tenants),
            vacancy: if total.vacancy == 0 {
                String::new()
            } else {
                euro(total.vacancy)
            },
            before,
            change,
            notable,
        });
    }
    let (sum_before, sum_change, _) = compared(sum_cost, previous.as_ref().map(|_| sum_before));
    if let Some(co2) = &view.co2 {
        sum_tenants -= co2.deducted();
        totals.push(TotalRow {
            header: false,
            sub: false,
            name: "CO₂-Kosten, Anteil des Vermieters".into(),
            key: "wie die Heizkosten".into(),
            cost: String::new(),
            quantity: String::new(),
            check: String::new(),
            tenants: euro(-co2.deducted()),
            vacancy: String::new(),
            before: String::new(),
            change: String::new(),
            notable: false,
        });
    }

    let mut parts = Vec::new();
    let (mut back, mut refund) = (0, 0);
    let (mut ready, mut generated, mut open_payments) = (0, 0, 0);
    for part in &outcome.parts {
        let letter = part.contract_id.and_then(|c| view.letter_for(c));
        let tenant = part
            .contract_id
            .and_then(|c| view.contract(c))
            .map_or_else(|| "Leerstand".to_owned(), |c| c.tenant().to_owned());
        let (kind, balance) = if part.contract_id.is_some() {
            signed(part.balance)
        } else {
            ("", String::new())
        };
        if part.contract_id.is_some() {
            if part.balance < 0 {
                back -= part.balance;
            } else {
                refund += part.balance;
            }
        }
        let errors = letter.map(|l| view.letter_errors(l)).unwrap_or_default();
        let errors: Vec<String> = errors
            .into_iter()
            .filter(|e| !outcome.errors.contains(e))
            .collect();
        let adjustment = letter
            .and_then(|l| view.adjustment(l).ok().flatten())
            .map(|a| {
                format!(
                    "{} → {} ab {}",
                    euro(a.old),
                    euro(a.new),
                    a.from.short_month()
                )
            })
            .unwrap_or_default();
        // Veraltet: das Schreiben sähe heute anders aus als beim Erzeugen
        let stale = letter.is_some_and(|l| view.is_stale(l));
        let payment = letter
            .filter(|l| l.is_sent())
            .and_then(|l| payments.get(&l.id));
        open_payments += usize::from(payment.is_some_and(payment::Payment::is_open));
        if let Some(l) = letter {
            if l.generated.is_some() {
                generated += 1;
            }
            if view.letter_errors(l).is_empty() {
                ready += 1;
            }
        }
        let contract = part.contract_id.and_then(|c| view.contract(c));
        parts.push(PartRow {
            unit: view.unit_name(part.unit_id),
            tenant,
            origin: match contract {
                Some(c) if c.local => "nur hier",
                Some(c) if c.original.is_some() => "angepasst",
                _ => "",
            },
            period: format!("{} – {} ({} Tage)", part.from, part.to, part.days),
            partial: part.is_partial(days),
            cost: euro(part.cost),
            prepayments: if part.contract_id.is_some() {
                euro(part.prepayments.total)
            } else {
                String::new()
            },
            balance,
            kind,
            adjustment,
            letter_id: letter.map(|l| l.id),
            errors,
            generated: letter.and_then(|l| l.generated.clone()).unwrap_or_default(),
            stale,
            recorded: letter.is_some_and(|l| view.is_recorded(l)),
            takeover: letter
                .filter(|l| !view.is_recorded(l))
                .and_then(|l| view.announced(l))
                .map(|a| format!("{} ab {}", euro(a.new), a.from.short_month()))
                .unwrap_or_default(),
            mailed_on: letter.map(|l| l.mailed_on.clone()).unwrap_or_default(),
            mailed_to: letter.map(|l| l.mailed_to.clone()).unwrap_or_default(),
            posted_on: letter
                .and_then(|l| l.posted_on)
                .map(|d| d.to_string())
                .unwrap_or_default(),
            mail_pending: letter
                .and_then(|l| mails.get(&l.id))
                .is_some_and(|m| !m.pending.is_empty()),
            mail_failed: letter
                .and_then(|l| mails.get(&l.id))
                .is_some_and(|m| !m.failed.is_empty()),
            mail_draft: letter
                .and_then(|l| mails.get(&l.id))
                .and_then(|m| m.drafts.first())
                .map(crate::mail::Message::href)
                .unwrap_or_default(),
            payment: payment.map(payment::Payment::chip),
        });
    }

    // Verteilung: Anteil je Position und Abschnitt
    let matrix_heads = outcome
        .parts
        .iter()
        .map(|part| {
            let who = part
                .contract_id
                .and_then(|c| view.contract(c))
                .map_or_else(|| "Leerstand".to_owned(), |c| c.tenant().to_owned());
            format!("{} · {who}", view.unit_name(part.unit_id))
        })
        .collect();
    let mut matrix: Vec<MatrixRow> = view
        .positions
        .iter()
        .filter_map(|position| {
            let total = outcome.total(position.id)?;
            Some(MatrixRow {
                name: position.name.clone(),
                cells: outcome
                    .parts
                    .iter()
                    .map(|part| {
                        part.line(position.id)
                            .map_or_else(String::new, |l| euro(l.share))
                    })
                    .collect(),
                total: euro(total.tenants + total.vacancy),
            })
        })
        .collect();
    if let Some(co2) = &view.co2 {
        matrix.push(MatrixRow {
            name: "CO₂-Kosten, Anteil des Vermieters".into(),
            cells: outcome
                .parts
                .iter()
                .map(|part| {
                    part.contract_id
                        .and_then(|contract| co2.shares.get(&contract))
                        .map_or_else(String::new, |share| euro(-share.landlord))
                })
                .collect(),
            total: euro(-co2.deducted()),
        });
    }
    matrix.push(MatrixRow {
        name: "Kosten".into(),
        cells: outcome.parts.iter().map(|p| euro(p.cost)).collect(),
        total: euro(outcome.distributed()),
    });

    // Einzelbeträge
    let direct_positions: Vec<&model::PositionRow> = view
        .positions
        .iter()
        .filter(|p| p.key == Key::Direct)
        .collect();
    let direct_columns = direct_positions
        .iter()
        .map(|position| {
            let total = outcome.total(position.id);
            let entered = total.map_or(0, |t| t.tenants + t.vacancy);
            let receipts = total.filter(|t| !t.prorated.is_empty()).map(|t| t.cost);
            DirectColumn {
                name: position.name.clone(),
                entered: euro(entered),
                receipts: receipts.map(euro).unwrap_or_default(),
                differs: receipts.is_some_and(|r| r != entered),
            }
        })
        .collect();
    let mut direct_rows: Vec<DirectRow> = view
        .letters
        .iter()
        .filter(|l| !direct_positions.is_empty() && view.outcome.part(l.contract_id).is_some())
        .map(|letter| {
            let part = view.outcome.part(letter.contract_id);
            DirectRow {
                field: format!("d{}", letter.id),
                tenant: view
                    .contract(letter.contract_id)
                    .map_or(letter.tenant.clone(), |c| c.tenant().to_owned()),
                unit: part.map(|p| view.unit_name(p.unit_id)).unwrap_or_default(),
                values: direct_positions
                    .iter()
                    .map(|p| {
                        (
                            p.id,
                            letter
                                .inputs
                                .direkt
                                .get(&p.id.to_string())
                                .cloned()
                                .unwrap_or_default(),
                        )
                    })
                    .collect(),
            }
        })
        .collect();
    // Leerstand, etwa mit seinem Anteil an der Heizkostenabrechnung
    for part in outcome
        .parts
        .iter()
        .filter(|p| p.contract_id.is_none() && !direct_positions.is_empty())
    {
        let key = model::vacancy_key(part.unit_id, part.from);
        let values = view.statement.vacancy_direct.get(&key);
        direct_rows.push(DirectRow {
            field: format!("v{}_{}", part.unit_id, part.from.iso()),
            tenant: format!("Leerstand {}", day_range(part.from, Some(part.to))),
            unit: view.unit_name(part.unit_id),
            values: direct_positions
                .iter()
                .map(|p| {
                    (
                        p.id,
                        values
                            .and_then(|v| v.get(&p.id.to_string()))
                            .cloned()
                            .unwrap_or_default(),
                    )
                })
                .collect(),
        });
    }
    direct_rows.sort_by(|a, b| a.unit.cmp(&b.unit));

    // Mietzeiten der Abrechnung
    let tenancies = view
        .tenancies
        .iter()
        .map(|t| {
            let contract = t.contract_id.and_then(|c| view.contract(c));
            TenancyView {
                id: t.id,
                unit: view.unit_name(t.unit_id),
                tenant: contract.map_or_else(|| t.tenant.clone(), |c| c.tenant().to_owned()),
                period: day_range(t.start, t.end),
                origin: match contract.and_then(|c| c.original) {
                    Some((start, end)) => format!("Eingangskontrolle {}", month_range(start, end)),
                    None if t.contract_id.is_some() => {
                        "Mietverhältnis nicht mehr in den Einheiten".into()
                    }
                    None => "nur in dieser Abrechnung".into(),
                },
            }
        })
        .collect();
    let unit_choices = view
        .statement
        .unit_ids
        .iter()
        .map(|id| Choice {
            value: id.to_string(),
            label: view.unit_name(*id),
        })
        .collect();
    let contract_choices = view
        .contracts
        .iter()
        .filter(|c| !c.local)
        .map(|c| {
            let (start, end) = c.original.unwrap_or((c.calc.start, c.calc.end));
            Choice {
                value: c.id().to_string(),
                label: format!(
                    "{} · {} ({})",
                    view.unit_name(c.calc.unit_id),
                    c.tenant(),
                    month_range(start, end)
                ),
            }
        })
        .collect();

    // Steuerbescheinigung: Sammelpositionen zählen mit ihren Unterpositionen
    let labor: Vec<LaborRow> = view
        .positions
        .iter()
        .filter(|p| !view.groups.contains(&p.id))
        .filter_map(|position| {
            let total = outcome.total(position.id)?;
            let kind = position
                .labor_kind
                .unwrap_or_else(|| labor::suggest(&position.name, position.cost_type));
            let labor = view.labor(position, kind);
            Some(LaborRow {
                position_id: position.id,
                name: position.name.clone(),
                suggested: position.labor_kind.is_none(),
                kinds: Kind::ALL
                    .into_iter()
                    .map(|k| (k.code(), k.label(), k == kind))
                    .collect(),
                percent: quantity(position.labor_percent),
                billed: euro(total.billed()),
                labor: if kind == Kind::None {
                    String::new()
                } else {
                    euro(labor.amount)
                },
                missing: labor.missing,
            })
        })
        .collect();

    let certificate = view.statement.settings.bescheinigung == "ja";
    let mut warnings = outcome.warnings.clone();
    // In die Bescheinigung kommt nur, was geprüft ist
    let missing: Vec<&str> = labor
        .iter()
        .filter(|row| row.suggested && !row.labor.is_empty())
        .map(|row| row.name.as_str())
        .collect();
    if certificate && !missing.is_empty() && view.letters.iter().any(|l| !l.is_sent()) {
        warnings.push(format!(
            "Steuerbescheinigung: Bitte unten die Vorschläge prüfen und speichern, bis dahin fehlt \
             dort {}.",
            missing.join(", ")
        ));
    }

    let deadline = view.statement.deadline();
    render(&Page {
        nav: "nebenkosten",
        notice: query.hinweis,
        id,
        period: view.statement.period(),
        letter_date: view.statement.letter_date.to_string(),
        days,
        deadline: deadline.to_string(),
        deadline_late: today.days_until(deadline) <= 60 && generated < view.letters.len(),
        errors: outcome.errors.clone(),
        warnings,
        sender_missing: !view.sender.is_complete(),
        totals,
        sum_cost: euro(sum_cost),
        sum_tenants: euro(sum_tenants),
        sum_vacancy: euro(sum_vacancy),
        parts,
        sum_balance_back: euro(back),
        sum_balance_refund: euro(refund),
        matrix_heads,
        matrix,
        direct_columns,
        direct_rows,
        tenancies,
        unit_choices,
        contract_choices,
        ready,
        generated,
        open_takeovers: view.letters.iter().filter(|l| is_open(&view, l)).count(),
        letters: view.letters.len(),
        unsent: view
            .letters
            .iter()
            .filter(|l| l.generated.is_some() && !l.is_sent())
            .count(),
        open_payments,
        today: today.iso(),
        property: view.property.clone(),
        previous: previous.map(|p| PreviousView {
            id: p.id,
            scaled: p
                .scaled_from
                .map(|from| format!("{from} auf {days} Tage"))
                .unwrap_or_default(),
            period: p.period,
        }),
        sum_before,
        sum_change,
        co2: co2_view(&view),
        unsorted: labor.iter().filter(|row| row.suggested).count(),
        labor,
        certificate,
    })
}

/// Eingaben und Ergebnis der CO₂-Aufteilung, nur bei Objekten mit Gas oder Öl
fn co2_view(view: &View) -> Option<Co2View> {
    let settings = view.co2_settings.as_ref()?;
    if view.statement.from.year < co2::FIRST_YEAR {
        return None;
    }
    let mut facts = Vec::new();
    if let Some(co2) = &view.co2 {
        if let Some((from, to)) = co2.tier {
            let limit = to.map_or_else(|| "oder mehr".into(), |to| format!("bis unter {to}"));
            facts.push((
                "Ausstoß im Zeitraum",
                format!("{} kg CO₂ je m²", decimal(co2.specific * 10)),
            ));
            facts.push((
                "Stufe",
                if co2.shortened {
                    format!("{from} {limit} kg im Jahr, für den kürzeren Zeitraum anteilig")
                } else {
                    format!("{from} {limit} kg im Jahr")
                },
            ));
        }
        let restricted = match co2.restriction {
            co2::Restriction::None => "",
            co2::Restriction::One => ", halbiert wegen der Beschränkung (§ 9)",
            co2::Restriction::Both => ", keine Aufteilung wegen der Beschränkungen (§ 9)",
        };
        facts.push((
            "Vermieter",
            format!(
                "{} % = {}{restricted}",
                decimal(co2.rate),
                euro(co2.landlord)
            ),
        ));
        facts.push((
            "Mieter",
            format!(
                "{} % = {}",
                decimal(labor::WHOLE - co2.rate),
                euro(co2.cost - co2.landlord)
            ),
        ));
    }
    let area: i64 = view
        .units
        .iter()
        .filter(|unit| view.statement.unit_ids.contains(&unit.id))
        .filter_map(|unit| unit.area)
        .sum();
    Some(Co2View {
        fuel: settings.fuel_label(),
        residential: settings.residential,
        input: view.statement.co2.clone(),
        area: decimal(area),
        facts,
    })
}

/// Speichert die Angaben zu den CO₂-Kosten des Zeitraums. Ob sie reichen, sagt die Abrechnung.
pub async fn save_co2(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(input): Form<co2::Input>,
) -> PageResult {
    let db = state.db().await?;
    let input = co2::Input {
        stand: match input.stand.as_str() {
            stand @ ("ja" | "messdienst") => stand.to_owned(),
            _ => String::new(),
        },
        emissionen: input.emissionen.trim().to_owned(),
        kosten: input.kosten.trim().to_owned(),
        flaeche: input.flaeche.trim().to_owned(),
    };
    let updated = db
        .execute(
            "UPDATE operating_costs.statements SET co2 = $2, updated_at = now() WHERE id = $1",
            &[&id, &serde_json::to_value(&input)?],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::NotFound);
    }
    Ok(redirect_with(
        &format!("{BASE}/abrechnungen/{id}"),
        "CO₂-Kosten gespeichert. Schon erzeugte Schreiben bitte neu erzeugen.",
    ))
}

/// Einordnung der Kostenpositionen für die Steuerbescheinigung. Sie gilt für alle Abrechnungen des
/// Objekts, das Beilegen nur für diese.
pub async fn save_certificate(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    let positions = model::positions(&**db, statement.property_id).await?;
    let back = format!("{BASE}/abrechnungen/{id}");
    let mut rows = Vec::new();
    for position in &positions {
        let Some(kind) = Kind::parse(field(&fields, &format!("art_{}", position.id))) else {
            continue;
        };
        let percent = field(&fields, &format!("anteil_{}", position.id));
        let percent = percent.trim().trim_end_matches('%').trim();
        match parse_amount(percent, false) {
            Ok(value) if value.is_none_or(|value| value <= labor::WHOLE) => {
                // Bei nicht begünstigten Kosten sagt der Anteil nichts
                rows.push((position.id, kind, value.filter(|_| kind != Kind::None)));
            }
            _ => {
                let message = format!(
                    "Nicht gespeichert. {}: Bitte den Anteil der Arbeitskosten in Prozent \
                     zwischen 0 und 100 angeben.",
                    position.name
                );
                return Ok(redirect_with(&back, &message));
            }
        }
    }
    let mut settings = statement.settings;
    settings.bescheinigung = if field(&fields, "beilegen") == "ja" {
        "ja".into()
    } else {
        "nein".into()
    };
    let tx = db.transaction().await?;
    for (position, kind, percent) in &rows {
        tx.execute(
            "UPDATE operating_costs.positions
             SET labor_kind = $2, labor_percent = round($3::bigint / 100.0, 2)
             WHERE id = $1",
            &[position, &kind.code(), percent],
        )
        .await?;
    }
    tx.execute(
        "UPDATE operating_costs.statements SET settings = $2, updated_at = now() WHERE id = $1",
        &[&id, &serde_json::to_value(&settings)?],
    )
    .await?;
    tx.commit().await?;
    Ok(redirect_with(
        &back,
        if settings.bescheinigung == "ja" {
            "Gespeichert. Die Steuerbescheinigung liegt neu erzeugten Schreiben bei."
        } else {
            "Gespeichert. Die Schreiben bleiben ohne Steuerbescheinigung."
        },
    ))
}

/// „Als verschickt vermerken“ für alle erzeugten Schreiben, die noch nicht verschickt sind
pub async fn mark_posted(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<PostedForm>,
) -> PageResult {
    let db = state.db().await?;
    model::statement(&**db, id).await?;
    let notice = match form.date(model::today(&**db).await?) {
        Err(message) => message,
        Ok(None) => "Verschickt am fehlt.".into(),
        Ok(Some(date)) => {
            let count = db
                .execute(
                    "UPDATE operating_costs.letters SET posted_on = $2::text::date
                     WHERE statement_id = $1 AND generated_at IS NOT NULL
                       AND mailed_at IS NULL AND posted_on IS NULL",
                    &[&id, &date.iso()],
                )
                .await?;
            format!("{count} Schreiben als verschickt am {date} vermerkt.")
        }
    };
    drop(db);
    crate::due::refresh_logged(&state).await;
    Ok(redirect_with(&format!("{BASE}/abrechnungen/{id}"), &notice))
}

/// Speichert die Einzelbeträge aller Schreiben, Felder `d<Schreiben>_<Position>`
pub async fn save_direct(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    let positions = model::positions(&**db, statement.property_id).await?;
    let letters = model::letters(&**db, id).await?;
    let tx = db.transaction().await?;
    let mut changed = 0;
    for letter in &letters {
        let mut inputs = letter.inputs.clone();
        for position in positions.iter().filter(|p| p.key == Key::Direct) {
            let name = format!("d{}_{}", letter.id, position.id);
            if !fields.iter().any(|(key, _)| *key == name) {
                continue;
            }
            let value = field(&fields, &name).trim().to_owned();
            if value.is_empty() {
                inputs.direkt.remove(&position.id.to_string());
            } else {
                inputs.direkt.insert(position.id.to_string(), value);
            }
        }
        if inputs.direkt != letter.inputs.direkt {
            tx.execute(
                "UPDATE operating_costs.letters SET inputs = $2 WHERE id = $1",
                &[&letter.id, &serde_json::to_value(&inputs)?],
            )
            .await?;
            changed += 1;
        }
    }
    // Leerstand: Felder v<Einheit>_<erster Tag>_<Position>
    let mut vacancy = model::VacancyDirect::new();
    for (name, value) in &fields {
        let Some(rest) = name.strip_prefix('v') else {
            continue;
        };
        let Some((key, position)) = rest.rsplit_once('_') else {
            continue;
        };
        let Some((unit, from)) = key.split_once('_') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || !positions.iter().any(|p| p.id.to_string() == position) {
            continue;
        }
        let Some(from) = Date::parse(from) else {
            continue;
        };
        let Ok(unit) = unit.parse::<i32>() else {
            continue;
        };
        vacancy
            .entry(model::vacancy_key(unit, from))
            .or_default()
            .insert(position.to_owned(), value.to_owned());
    }
    if vacancy != statement.vacancy_direct {
        tx.execute(
            "UPDATE operating_costs.statements SET vacancy_direct = $2, updated_at = now()
             WHERE id = $1",
            &[&id, &serde_json::to_value(&vacancy)?],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(redirect_with(
        &format!("{BASE}/abrechnungen/{id}"),
        &format!("Einzelbeträge gespeichert ({changed} Schreiben geändert)."),
    ))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct TenancyForm {
    pub einheit: String,
    /// Mietverhältnis der Eingangskontrolle; leer: nur in dieser Abrechnung
    pub vertrag: String,
    pub mieter: String,
    pub von: String,
    pub bis: String,
    pub sprache: String,
}

/// Mietzeit eines Mietverhältnisses in dieser Abrechnung ändern oder eines nur für diese
/// Abrechnung anlegen
pub async fn save_tenancy(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<TenancyForm>,
) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    let back = format!("{BASE}/abrechnungen/{id}");
    let start = match parse_date(&form.von, "Mietzeit von") {
        Ok(date) => date,
        Err(message) => return Ok(redirect_with(&back, &message)),
    };
    let end = match optional_date(&form.bis, "Mietzeit bis") {
        Ok(date) => date,
        Err(message) => return Ok(redirect_with(&back, &message)),
    };
    if end.is_some_and(|end| end < start) {
        return Ok(redirect_with(&back, "Die Mietzeit endet vor ihrem Anfang."));
    }
    if let Ok(contract_id) = form.vertrag.parse::<i32>() {
        let contracts = model::contracts(&**db, &statement.unit_ids).await?;
        let Some(contract) = contracts.iter().find(|c| c.id() == contract_id) else {
            return Ok(redirect_with(
                &back,
                "Das Mietverhältnis gehört nicht zu den Einheiten der Abrechnung.",
            ));
        };
        db.execute(
            "INSERT INTO operating_costs.tenancies
                 (statement_id, contract_id, unit_id, start_date, end_date)
             VALUES ($1, $2, $3, $4::text::date, $5::text::date)
             ON CONFLICT (statement_id, contract_id) DO UPDATE
             SET start_date = excluded.start_date, end_date = excluded.end_date",
            &[
                &id,
                &contract_id,
                &contract.calc.unit_id,
                &start.iso(),
                &end.map(Date::iso),
            ],
        )
        .await?;
    } else {
        let Some(unit_id) = form
            .einheit
            .parse::<i32>()
            .ok()
            .filter(|u| statement.unit_ids.contains(u))
        else {
            return Ok(redirect_with(&back, "Bitte die Einheit wählen."));
        };
        if form.mieter.trim().is_empty() {
            return Ok(redirect_with(&back, "Bitte die Mieter eintragen."));
        }
        let language = if form.sprache == "en" { "en" } else { "de" };
        db.execute(
            "INSERT INTO operating_costs.tenancies
                 (statement_id, unit_id, tenant, start_date, end_date, language)
             VALUES ($1, $2, $3, $4::text::date, $5::text::date, $6)",
            &[
                &id,
                &unit_id,
                &form.mieter.trim(),
                &start.iso(),
                &end.map(Date::iso),
                &language,
            ],
        )
        .await?;
    }
    sync_letters(&state, &**db, &statement, true).await?;
    Ok(redirect_with(
        &back,
        "Mietzeit gespeichert. Schon erzeugte Schreiben bitte neu erzeugen.",
    ))
}

pub async fn delete_tenancy(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let statement_id: i32 = db
        .query_opt(
            "DELETE FROM operating_costs.tenancies WHERE id = $1 RETURNING statement_id",
            &[&id],
        )
        .await?
        .ok_or(AppError::NotFound)?
        .get(0);
    let statement = model::statement(&**db, statement_id).await?;
    sync_letters(&state, &**db, &statement, true).await?;
    Ok(redirect_with(
        &format!("{BASE}/abrechnungen/{statement_id}"),
        "Mietzeit entfernt: es gilt wieder die Eingangskontrolle.",
    ))
}

/// Erzeugt alle Schreiben ohne Fehler
pub async fn generate_all(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let mut db = state.db().await?;
    let view = View::load(&**db, id).await?;
    let mut done = 0;
    let mut failed = Vec::new();
    let mut notes = Vec::new();
    for letter in &view.letters {
        match statement::generate(&state, &mut db, &view, letter).await? {
            Ok(notice) => {
                done += 1;
                if notice.contains("Eingangskontrolle") {
                    notes.push(notice);
                }
            }
            Err(errors) => {
                let tenant = view
                    .contract(letter.contract_id)
                    .map_or(letter.tenant.clone(), |c| c.tenant().to_owned());
                failed.push(format!(
                    "{tenant}: {}",
                    errors.first().cloned().unwrap_or_default()
                ));
            }
        }
    }
    let mut notice = format!("{done} Schreiben erzeugt.");
    if !failed.is_empty() {
        notice.push_str(&format!(" Nicht erzeugt: {}", failed.join("; ")));
    }
    for note in notes
        .iter()
        .filter_map(|n| n.split_once(" erzeugt. ").map(|(_, rest)| rest))
    {
        notice.push(' ');
        notice.push_str(note);
    }
    Ok(redirect_with(&format!("{BASE}/abrechnungen/{id}"), &notice))
}

#[derive(Deserialize)]
pub struct TakeoverForm {
    /// Nur dieses Schreiben, ohne Angabe alle offenen
    schreiben: Option<i32>,
}

/// Trägt neue Vorauszahlungen in die Eingangskontrolle ein: für ein Schreiben oder für alle
/// offenen, bei denen das Eintragen nicht abgewählt ist
pub async fn take_over(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<TakeoverForm>,
) -> PageResult {
    let mut db = state.db().await?;
    let view = View::load(&**db, id).await?;
    let mut messages = Vec::new();
    for letter in &view.letters {
        let chosen = match form.schreiben {
            Some(only) => letter.id == only,
            None => is_open(&view, letter),
        };
        let Some(adjustment) = view.announced(letter).filter(|_| chosen) else {
            continue;
        };
        let tenant = view
            .contract(letter.contract_id)
            .map_or(letter.tenant.as_str(), |c| c.tenant());
        let tx = db.transaction().await?;
        match statement::record(&*tx, letter.id, letter.contract_id, &adjustment).await? {
            Ok(text) => {
                tx.commit().await?;
                messages.push(format!("{tenant}: {text}"));
            }
            Err(message) => messages.push(format!("{tenant}: Nicht eingetragen. {message}")),
        }
    }
    if messages.is_empty() {
        messages.push("Keine neue Vorauszahlung zum Eintragen.".into());
    }
    Ok(redirect_with(
        &format!("{BASE}/abrechnungen/{id}"),
        &messages.join(" "),
    ))
}

/// Neue Vorauszahlung, die noch in die Eingangskontrolle soll
fn is_open(view: &View, letter: &LetterRow) -> bool {
    letter.inputs.records() && !view.is_recorded(letter) && view.announced(letter).is_some()
}

/// Alle erzeugten Schreiben in einem PDF, zum Drucken
pub async fn pdf(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    let property = model::property(&**db, statement.property_id).await?;
    let mut letters: Vec<(String, String, serde_json::Value, serde_json::Value)> =
        model::letters(&**db, id)
            .await?
            .into_iter()
            .filter_map(|letter| {
                let context = letter.context?;
                let brief = statement::complete(context.get("brief")?.clone());
                let sender = context.get("absender")?.clone();
                let unit = brief
                    .get("einheit")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_owned();
                let from = brief
                    .pointer("/mietzeit/von")
                    .and_then(|u| u.as_str())
                    .unwrap_or("")
                    .to_owned();
                Some((unit, from, brief, sender))
            })
            .collect();
    if letters.is_empty() {
        return Ok(redirect_with(
            &format!("{BASE}/abrechnungen/{id}"),
            "Es gibt noch kein erzeugtes Schreiben.",
        ));
    }
    letters.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let sender = letters[0].3.clone();
    let briefe = letters.into_iter().map(|(_, _, brief, _)| brief).collect();
    let tex = state
        .templates
        .render("rahmen.tex", &statement::document(&sender, briefe), None)
        .map_err(|message| AppError::Unavailable(format!("Vorlage: {message}")))?;
    let pdf = state
        .builder
        .build(&tex)
        .await
        .map_err(|error| AppError::Unavailable(format!("PDF: {error}")))?;
    let name = format!(
        "{}_Betriebskosten_{}",
        statement.to.iso(),
        slug(&property.name)
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{name}.pdf\""),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                "frame-ancestors 'none'".to_owned(),
            ),
        ],
        pdf,
    )
        .into_response())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ExportQuery {
    pub format: String,
    /// "details": eine Zeile je Mieter und Kostenposition
    pub art: String,
}

const RESULT_COLUMNS: &[&str] = &[
    "einheit",
    "mieter",
    "von",
    "bis",
    "tage",
    "kosten",
    "vorauszahlungen",
    "ergebnis",
    "neue_vorauszahlung",
    "neu_ab",
    "erzeugt",
    "eingetragen",
];

const DETAIL_COLUMNS: &[&str] = &[
    "einheit",
    "mieter",
    "von",
    "bis",
    "position",
    "schluessel",
    "menge_gesamt",
    "menge_anteil",
    "kosten_gesamt",
    "anteil",
];

/// Ergebnis je Mietverhältnis oder alle Anteile, für eine Tabelle
pub async fn export(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<ExportQuery>,
) -> PageResult {
    let db = state.db().await?;
    let view = View::load(&**db, id).await?;
    let outcome = &view.outcome;
    let who = |contract_id: Option<i32>| {
        contract_id
            .and_then(|c| view.contract(c))
            .map_or_else(|| "Leerstand".to_owned(), |c| c.tenant().to_owned())
    };
    let base = format!(
        "abrechnung-{}-{}",
        slug(&view.property.name),
        view.statement.to.iso_month()
    );
    if query.art == "details" {
        let mut table = Table::new(format!("{base}-details"), DETAIL_COLUMNS);
        for part in &outcome.parts {
            for position in &view.positions {
                let (Some(total), Some(line)) =
                    (outcome.total(position.id), part.line(position.id))
                else {
                    continue;
                };
                table.rows.push(vec![
                    Cell::Text(Some(view.unit_name(part.unit_id))),
                    Cell::Text(Some(who(part.contract_id))),
                    Cell::Text(Some(part.from.iso())),
                    Cell::Text(Some(part.to.iso())),
                    Cell::Text(Some(position.name.clone())),
                    Cell::Text(Some(position.key_text())),
                    Cell::Money(total.quantity),
                    Cell::Money(line.quantity),
                    Cell::Money(Some(total.billed())),
                    Cell::Money(Some(line.share)),
                ]);
            }
        }
        return table.download(&query.format);
    }
    let mut table = Table::new(base, RESULT_COLUMNS);
    for part in &outcome.parts {
        let letter = part.contract_id.and_then(|c| view.letter_for(c));
        let adjustment = letter.and_then(|l| view.adjustment(l).ok().flatten());
        table.rows.push(vec![
            Cell::Text(Some(view.unit_name(part.unit_id))),
            Cell::Text(Some(who(part.contract_id))),
            Cell::Text(Some(part.from.iso())),
            Cell::Text(Some(part.to.iso())),
            Cell::Int(Some(part.days)),
            Cell::Money(Some(part.cost)),
            Cell::Money(part.contract_id.map(|_| part.prepayments.total)),
            Cell::Money(part.contract_id.map(|_| part.balance)),
            Cell::Money(adjustment.as_ref().map(|a| a.new)),
            Cell::Text(adjustment.as_ref().map(|a| a.from.iso())),
            Cell::Text(letter.and_then(|l| l.generated.clone())),
            Cell::Bool(letter.is_some_and(|l| l.recorded)),
        ]);
    }
    table.download(&query.format)
}

pub async fn delete(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<ConfirmForm>,
) -> PageResult {
    let db = state.db().await?;
    let statement = model::statement(&**db, id).await?;
    if form.bestaetigt != "ja" {
        let message = "Zum Löschen bitte „Mit allen Schreiben löschen“ ankreuzen.".to_owned();
        let form = StatementForm::from_statement(&statement);
        return form_page(&**db, Some(id), form, vec![message]).await;
    }
    let letters = model::letters(&**db, id).await?;
    db.execute(
        "DELETE FROM operating_costs.statements WHERE id = $1",
        &[&id],
    )
    .await?;
    for letter in letters.iter().filter(|l| !l.file.is_empty()) {
        crate::mail::discard_letter(&**db, letter.id).await?;
        if let Err(error) = state.files.delete(&letter.file).await {
            eprintln!("Dateien {} nicht gelöscht: {error:#}", letter.file);
        }
    }
    Ok(redirect_with(
        &format!("{BASE}/"),
        &format!("Abrechnung {} gelöscht.", statement.period()),
    ))
}
