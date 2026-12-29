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

use super::{BASE, optional_date, parse_date, redirect_with, shares};
use crate::{
    calc,
    date::Date,
    exchange::{Cell, FormatQuery, Outcome, Table, counts},
    filters,
    format::{amount_input, euro},
    formula,
    model::{self, Category, CostRow, PositionRow, Property, Transaction},
    period, split,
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
    /// Bei Unterpositionen die Sammelposition, deren Belege aufgeteilt werden
    pub parent: String,
    /// Sammelposition: Belege werden auf die Unterpositionen aufgeteilt, hier steht nur, was
    /// davon übrig ist
    pub group: bool,
    /// Belege der Sammelposition ohne Aufteilung
    pub open: usize,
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
    /// Beleg einer Sammelposition, der noch nicht aufgeteilt ist
    pub open: bool,
    /// Anteil einer Unterposition: Betrag des ganzen Belegs der Sammelposition
    pub whole: String,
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
    /// Belege aus Umsätzen, deren Zeitraum sich neu bestimmen lässt
    from_transactions: bool,
    show_ignored: bool,
    suggestions: Option<Vec<Suggestion>>,
    suggestion_hint: String,
    /// Vorschläge, deren Kategorie genau einer Position zugeordnet ist
    takeable: usize,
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

/// Angezeigter Zeitraum der Belege-Seite, ohne gültige Angabe der voreingestellte
async fn view_period(
    db: &impl GenericClient,
    property_id: i32,
    from: &str,
    to: &str,
) -> Result<(Date, Date), AppError> {
    let (default_from, default_to) = default_period(db, property_id).await?;
    let from = optional_date(from, "Von")
        .ok()
        .flatten()
        .unwrap_or(default_from);
    let to = optional_date(to, "Bis")
        .ok()
        .flatten()
        .filter(|to| *to >= from)
        .unwrap_or(default_to.max(from));
    Ok((from, to))
}

/// Belege-Seite mit diesem Zeitraum
fn list_url(property_id: i32, (from, to): (Date, Date)) -> String {
    format!(
        "{BASE}/objekte/{property_id}/kosten?von={}&bis={}",
        from.iso(),
        to.iso()
    )
}

/// Buchungsdaten, aus denen Umsätze vorgeschlagen werden
fn suggestion_window((from, to): (Date, Date)) -> (Date, Date) {
    (from.add_months(-3), to.add_months(12))
}

/// Positionen je Kategorie
fn positions_by_category(positions: &[PositionRow]) -> BTreeMap<i32, Vec<&PositionRow>> {
    let mut mapped: BTreeMap<i32, Vec<&PositionRow>> = BTreeMap::new();
    for position in positions {
        for category_id in &position.category_ids {
            mapped.entry(*category_id).or_default().push(position);
        }
    }
    mapped
}

/// Kosten je Position im Zeitraum und ihre Summe, wie in der Abrechnung: Die Belege einer
/// Sammelposition zählen bei ihren Unterpositionen, bei ihr selbst bleibt, was nicht
/// aufgeteilt ist.
fn summarize(
    positions: &[PositionRow],
    expansion: &split::Expansion,
    period: (Date, Date),
) -> (Vec<Summary>, i64) {
    let groups = model::groups(positions);
    let inside = |from: Date, to: Date| calc::prorate(0, (from, to), period).0 > 0;
    let mut total = 0;
    let summaries = positions
        .iter()
        .map(|position| {
            let rest = expansion
                .unallocated
                .iter()
                .filter(|p| p.group_id == position.id)
                .map(split::Piece::cost);
            let costs: Vec<calc::Cost> = expansion
                .costs
                .iter()
                .chain(&expansion.missing)
                .filter(|c| c.position_id == position.id)
                .cloned()
                .chain(rest)
                .filter(|c| inside(c.from, c.to))
                .collect();
            // Belege und ihre Zeiträume, bei der Sammelposition auch die ganz aufgeteilten
            let mut services: BTreeMap<i32, (Date, Date)> =
                costs.iter().map(|c| (c.id, (c.from, c.to))).collect();
            services.extend(
                expansion
                    .pieces
                    .values()
                    .filter(|p| p.group_id == position.id && inside(p.from, p.to))
                    .map(|p| (p.cost_id, (p.from, p.to))),
            );
            let amount = calc::cents(costs.iter().map(|c| calc::prorate_micro(c, period)).sum());
            total += amount;
            let covered =
                calc::covered_days(&services.values().copied().collect::<Vec<_>>(), period);
            Summary {
                id: position.id,
                name: position.name.clone(),
                key: position.key_text(),
                count: services.len(),
                amount: euro(amount),
                covered,
                complete: covered == period.0.days_until(period.1) + 1,
                direct: position.key == calc::Key::Direct,
                parent: position
                    .parent_id
                    .and_then(|id| positions.iter().find(|p| p.id == id))
                    .map_or_else(String::new, |p| p.name.clone()),
                group: groups.contains(&position.id),
                open: expansion
                    .missing
                    .iter()
                    .filter(|c| c.position_id == position.id && inside(c.from, c.to))
                    .count(),
            }
        })
        .collect();
    (summaries, total)
}

pub async fn page(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<ListQuery>,
) -> PageResult {
    let db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let period = view_period(&**db, property_id, &query.von, &query.bis).await?;
    let (from, to) = period;
    let positions = model::positions(&**db, property_id).await?;
    let all_costs = model::costs(&**db, property_id).await?;
    let selected: Option<i32> = query.position.parse().ok();
    let name_of = |id: i32| {
        positions
            .iter()
            .find(|p| p.id == id)
            .map_or_else(String::new, |p| p.name.clone())
    };

    let splits = model::splits(&**db, property_id).await?;
    let known = model::known_splits(&**db, property_id, &splits).await?;
    let expansion = split::expand(
        &all_costs.iter().map(CostRow::calc).collect::<Vec<_>>(),
        &model::parents(&positions),
        &known,
    );
    let (summaries, total) = summarize(&positions, &expansion, period);

    let costs = all_costs
        .iter()
        .filter(|c| calc::prorate(c.amount, (c.from, c.to), period).0 > 0)
        .filter_map(|c| {
            // Gewählte Unterposition: ihr Anteil am Beleg der Sammelposition
            let share = expansion
                .pieces
                .values()
                .find(|p| p.cost_id == c.id && selected.is_some() && p.position_id == selected);
            if share.is_none() && selected.is_some_and(|id| c.position_id != id) {
                return None;
            }
            let amount = share.map_or(c.amount, |p| calc::cents(p.micro));
            let (days, inside) = calc::prorate(amount, (c.from, c.to), period);
            Some(CostView {
                id: c.id,
                position: name_of(c.position_id),
                service: format!("{} – {}", c.from, c.to),
                amount: euro(amount),
                inside: euro(inside),
                partial: days < c.from.days_until(c.to) + 1,
                formula: c.formula.clone(),
                note: c.note.clone(),
                transaction: c.transaction_id.is_some(),
                open: expansion.missing.iter().any(|m| m.id == c.id),
                whole: share.map_or_else(String::new, |_| euro(c.amount)),
            })
        })
        .collect();

    let from_transactions = all_costs
        .iter()
        .any(|c| c.transaction_id.is_some() && selected.is_none_or(|id| c.position_id == id));

    // Vorschläge aus den Umsätzen der Kategorien, die einer Position zugeordnet sind
    let show_ignored = query.ignoriert == "ja";
    let categories = model::all_categories(&**db).await?;
    let mapped = positions_by_category(&positions);
    let category_ids: Vec<i32> = mapped.keys().copied().collect();
    let (window_from, window_to) = suggestion_window(period);
    let mut takeable = 0;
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
        let transactions =
            model::transactions(&**db, &category_ids, window_from, window_to, show_ignored).await?;
        takeable = transactions.as_ref().map_or(0, |list| {
            list.iter()
                .filter(|t| mapped.get(&t.category_id).is_some_and(|p| p.len() == 1))
                .count()
        });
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
                    "Umsätze der Kategorien mit Buchung vom {window_from} bis {window_to}, die noch kein Beleg sind."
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
        from_transactions,
        show_ignored,
        suggestions,
        suggestion_hint,
        takeable,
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
    /// Davon Arbeitskosten laut Rechnung
    pub arbeitskosten: String,
    pub umsatz: String,
    /// "weiter": nach dem Speichern gleich den nächsten Beleg erfassen
    pub weiter: String,
    /// Zeitraum der Belege-Seite, zu dem es nach dem Speichern zurückgeht
    pub anzeige_von: String,
    pub anzeige_bis: String,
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
    labor: Option<i64>,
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
            arbeitskosten: cost.labor.map(amount_input).unwrap_or_default(),
            umsatz: cost
                .transaction_id
                .map(|t| model::transaction_key(t, cost.transaction_part))
                .unwrap_or_default(),
            ..Self::default()
        }
    }

    /// Betrag, Notiz und Leistungszeitraum aus einem Umsatz, siehe [`period::for_payment`]
    fn take_transaction(&mut self, t: &Transaction, positions: &[PositionRow], known: &Known) {
        self.umsatz = t.key();
        self.betrag = amount_input(-t.amount);
        self.notiz = [t.counterparty.trim(), t.description.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(": ")
            .chars()
            .take(200)
            .collect();
        if let Some(position) = positions.iter().find(|p| p.id.to_string() == self.position) {
            let (from, to) = known.period(position, t);
            self.von = from.iso();
            self.bis = to.iso();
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
        let labor = formula::evaluate(&self.arbeitskosten).unwrap_or_else(|message| {
            errors.push(format!("Arbeitskosten: {message}"));
            None
        });
        if let (Some(labor), Some(amount)) = (labor, amount)
            && (labor.abs() > amount.abs() || labor * amount < 0)
        {
            errors.push("Die Arbeitskosten sind höher als der Betrag.".into());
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
                    labor,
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
    notice: String,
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
    /// Aufteilung auf die Unterpositionen, bei Belegen von Sammelpositionen
    panel: Option<shares::Panel>,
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
    mut form: CostForm,
    notice: String,
    errors: Vec<String>,
) -> PageResult {
    let property = model::property(db, property_id).await?;
    let positions = model::positions(db, property_id).await?;
    let transaction = model::transaction(db, &form.umsatz).await?;
    let preview = match formula::evaluate(&form.betrag) {
        Ok(Some(amount)) if formula::is_formula(&form.betrag) => format!("= {}", euro(amount)),
        _ => String::new(),
    };
    let view = view_period(db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    form.anzeige_von = view.0.iso();
    form.anzeige_bis = view.1.iso();
    let panel = match id {
        Some(id) => {
            let (_, cost) = cost_row(db, id).await?;
            shares::panel(db, property_id, &cost, &positions).await?
        }
        None => None,
    };
    render(&CostPage {
        nav: "nebenkosten",
        notice,
        panel,
        errors,
        back: list_url(property_id, view),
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

/// Vorhandene Belege des Objekts mit Buchungstag und Empfänger ihrer Umsätze, um den
/// Leistungszeitraum weiterer Umsätze zu bestimmen
struct Known {
    costs: Vec<CostRow>,
    bookings: BTreeMap<i64, (Date, String)>,
}

impl Known {
    /// `None`, wenn die Umsätze nicht lesbar sind
    async fn load(db: &impl GenericClient, property_id: i32) -> Result<Option<Self>, AppError> {
        let costs = model::costs(db, property_id).await?;
        let ids: Vec<i64> = costs.iter().filter_map(|c| c.transaction_id).collect();
        Ok(model::bookings(db, &ids)
            .await?
            .map(|bookings| Self { costs, bookings }))
    }

    fn counterparty(&self, cost: &CostRow) -> String {
        cost.transaction_id
            .and_then(|id| self.bookings.get(&id))
            .map(|(_, name)| period::counterparty_key(name))
            .unwrap_or_default()
    }

    /// Belege der Position, die `skip` erfüllen, nicht
    fn of(&self, position_id: i32, skip: impl Fn(&CostRow) -> bool) -> Vec<period::Known> {
        self.costs
            .iter()
            .filter(|c| c.position_id == position_id && !skip(c))
            .map(|c| period::Known {
                from: c.from,
                to: c.to,
                amount: c.amount,
                counterparty: self.counterparty(c),
            })
            .collect()
    }

    fn period(&self, position: &PositionRow, t: &Transaction) -> (Date, Date) {
        period::for_payment(
            position.billing,
            &self.of(position.id, |_| false),
            t.date,
            -t.amount,
            &period::counterparty_key(&t.counterparty),
        )
    }

    fn add(&mut self, cost: CostRow, t: &Transaction) {
        self.bookings.insert(t.id, (t.date, t.counterparty.clone()));
        self.costs.push(cost);
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NewQuery {
    pub hinweis: String,
    pub position: String,
    pub umsatz: String,
    pub anzeige_von: String,
    pub anzeige_bis: String,
}

pub async fn new_form(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Query(query): Query<NewQuery>,
) -> PageResult {
    let db = state.db().await?;
    let positions = model::positions(&**db, property_id).await?;
    let known = Known::load(&**db, property_id).await?.unwrap_or(Known {
        costs: model::costs(&**db, property_id).await?,
        bookings: BTreeMap::new(),
    });
    let mut form = CostForm {
        position: query.position,
        anzeige_von: query.anzeige_von,
        anzeige_bis: query.anzeige_bis,
        ..CostForm::default()
    };
    if let Some(t) = model::transaction(&**db, &query.umsatz).await? {
        if form.position.is_empty()
            && let Some(position) = positions
                .iter()
                .find(|p| p.category_ids.contains(&t.category_id))
        {
            form.position = position.id.to_string();
        }
        form.take_transaction(&t, &positions, &known);
    } else if let Some(position) = positions.iter().find(|p| p.id.to_string() == form.position)
        && let Some(last) = known
            .costs
            .iter()
            .filter(|c| c.position_id == position.id)
            .max_by_key(|c| (c.to, c.id))
    {
        // von Hand: der Zeitraum nach dem letzten Beleg
        let (from, to) = position.billing.period_from(last.to.add_days(1));
        form.von = from.iso();
        form.bis = to.iso();
    }
    cost_page(&**db, property_id, None, form, query.hinweis, Vec::new()).await
}

/// Speichert einen Beleg; `false`, wenn sein Umsatz schon ein Beleg ist
async fn insert_cost(
    db: &impl GenericClient,
    cost: &ValidCost,
) -> Result<bool, tokio_postgres::Error> {
    let inserted = db
        .execute(
            "INSERT INTO operating_costs.costs
                 (position_id, amount, formula, service_from, service_to, note, transaction_id,
                  transaction_part, labor)
             VALUES ($1, round($2::bigint / 100.0, 2), $3, $4::text::date, $5::text::date, $6, $7,
                     $8, round($9::bigint / 100.0, 2))
             ON CONFLICT DO NOTHING",
            &[
                &cost.position_id,
                &cost.amount,
                &cost.formula,
                &cost.from.iso(),
                &cost.to.iso(),
                &cost.note,
                &cost.transaction_id,
                &cost.transaction_part,
                &cost.labor,
            ],
        )
        .await?;
    Ok(inserted > 0)
}

/// Hinweis, wenn der Beleg im angezeigten Zeitraum nicht zu sehen ist
fn outside_hint(cost: &ValidCost, view: (Date, Date)) -> &'static str {
    if calc::prorate(cost.amount, (cost.from, cost.to), view).0 > 0 {
        ""
    } else {
        " Sein Leistungszeitraum liegt außerhalb des angezeigten Zeitraums."
    }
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
        Err(errors) => {
            return cost_page(&**db, property_id, None, form, String::new(), errors).await;
        }
    };
    if !insert_cost(&**db, &cost).await? {
        let message = "Dieser Umsatz ist schon ein Beleg.".to_owned();
        return cost_page(&**db, property_id, None, form, String::new(), vec![message]).await;
    }
    let view = view_period(&**db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    let name = positions
        .iter()
        .find(|p| p.id == cost.position_id)
        .map_or("", |p| p.name.as_str());
    let notice = format!(
        "Beleg {} über {} gespeichert.{}",
        name,
        euro(cost.amount),
        outside_hint(&cost, view)
    );
    if form.weiter == "ja" {
        return Ok(redirect_with(
            &format!(
                "{BASE}/objekte/{property_id}/kosten/neu?anzeige_von={}&anzeige_bis={}",
                view.0.iso(),
                view.1.iso()
            ),
            &notice,
        ));
    }
    Ok(redirect_with(&list_url(property_id, view), &notice))
}

pub async fn cost_row(db: &impl GenericClient, id: i32) -> Result<(i32, CostRow), AppError> {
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

/// Zeitraum der Belege-Seite, von der aus ein Beleg geöffnet oder gelöscht wird
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ViewForm {
    pub hinweis: String,
    pub anzeige_von: String,
    pub anzeige_bis: String,
}

pub async fn edit_form(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(view): Query<ViewForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, cost) = cost_row(&**db, id).await?;
    let form = CostForm {
        anzeige_von: view.anzeige_von,
        anzeige_bis: view.anzeige_bis,
        ..CostForm::from_row(&cost)
    };
    cost_page(&**db, property_id, Some(id), form, view.hinweis, Vec::new()).await
}

pub async fn update(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<CostForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, before) = cost_row(&**db, id).await?;
    let positions = model::positions(&**db, property_id).await?;
    let cost = match form.validate(&positions) {
        Ok(cost) => cost,
        Err(errors) => {
            return cost_page(&**db, property_id, Some(id), form, String::new(), errors).await;
        }
    };
    db.execute(
        "UPDATE operating_costs.costs SET position_id = $2, amount = round($3::bigint / 100.0, 2),
             formula = $4, service_from = $5::text::date, service_to = $6::text::date, note = $7,
             labor = round($8::bigint / 100.0, 2)
         WHERE id = $1",
        &[
            &id,
            &cost.position_id,
            &cost.amount,
            &cost.formula,
            &cost.from.iso(),
            &cost.to.iso(),
            &cost.note,
            &cost.labor,
        ],
    )
    .await?;
    if cost.position_id != before.position_id {
        // Die Aufteilung gehört zu den Unterpositionen der bisherigen Position
        db.execute(
            "DELETE FROM operating_costs.cost_splits WHERE cost_id = $1",
            &[&id],
        )
        .await?;
    }
    let view = view_period(&**db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    Ok(redirect_with(
        &list_url(property_id, view),
        &format!(
            "Beleg über {} gespeichert.{}",
            euro(cost.amount),
            outside_hint(&cost, view)
        ),
    ))
}

pub async fn delete(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<ViewForm>,
) -> PageResult {
    let db = state.db().await?;
    let (property_id, cost) = cost_row(&**db, id).await?;
    db.execute("DELETE FROM operating_costs.costs WHERE id = $1", &[&id])
        .await?;
    let view = view_period(&**db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    Ok(redirect_with(
        &list_url(property_id, view),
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

/// Alle Vorschläge des angezeigten Zeitraums als Belege übernehmen, wie mit „Übernehmen“.
/// Umsätze, deren Kategorie mehreren Positionen zugeordnet ist, bleiben stehen.
pub async fn take_all(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<ViewForm>,
) -> PageResult {
    let mut db = state.db().await?;
    let view = view_period(&**db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    let back = list_url(property_id, view);
    let positions = model::positions(&**db, property_id).await?;
    let mapped = positions_by_category(&positions);
    let category_ids: Vec<i32> = mapped.keys().copied().collect();
    let (window_from, window_to) = suggestion_window(view);
    let transactions = if category_ids.is_empty() {
        Vec::new()
    } else {
        match model::transactions(&**db, &category_ids, window_from, window_to, false).await? {
            Some(list) => list,
            None => return Ok(redirect_with(&back, "Die Umsätze sind nicht lesbar.")),
        }
    };
    let Some(mut known) = Known::load(&**db, property_id).await? else {
        return Ok(redirect_with(&back, "Die Umsätze sind nicht lesbar."));
    };
    let (mut taken, mut ambiguous, mut failed, mut sum) = (0, 0, 0, 0);
    let tx = db.transaction().await?;
    // älteste zuerst: jeder Beleg setzt die Kette seiner Art fort
    for t in transactions.iter().rev() {
        let [position] = mapped.get(&t.category_id).map_or(&[][..], Vec::as_slice) else {
            ambiguous += 1;
            continue;
        };
        let mut form = CostForm {
            position: position.id.to_string(),
            ..CostForm::default()
        };
        form.take_transaction(t, &positions, &known);
        let Ok(cost) = form.validate(&positions) else {
            failed += 1;
            continue;
        };
        if insert_cost(&*tx, &cost).await? {
            taken += 1;
            sum += cost.amount;
            known.add(
                CostRow {
                    id: 0,
                    position_id: cost.position_id,
                    amount: cost.amount,
                    formula: cost.formula,
                    from: cost.from,
                    to: cost.to,
                    note: cost.note,
                    transaction_id: cost.transaction_id,
                    transaction_part: cost.transaction_part,
                    labor: cost.labor,
                },
                t,
            );
        }
    }
    tx.commit().await?;
    let mut notice = format!("{taken} Belege über zusammen {} übernommen.", euro(sum));
    if ambiguous > 0 {
        notice.push_str(&format!(
            " {ambiguous} Umsätze sind noch offen, weil ihre Kategorie mehreren Positionen zugeordnet ist."
        ));
    }
    if failed > 0 {
        notice.push_str(&format!(
            " {failed} Umsätze ließen sich nicht übernehmen, bitte einzeln öffnen."
        ));
    }
    Ok(redirect_with(&back, &notice))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RecomputeForm {
    pub anzeige_von: String,
    pub anzeige_bis: String,
    /// leer für alle Positionen
    pub position: String,
}

/// Bestimmt den Leistungszeitraum aller Belege aus Umsätzen neu, als würden sie in der
/// Reihenfolge ihrer Buchung übernommen. Belege von Hand bleiben, wie sie sind, und geben
/// den Ketten ihren Anfang.
pub async fn recompute(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(form): Form<RecomputeForm>,
) -> PageResult {
    let mut db = state.db().await?;
    let view = view_period(&**db, property_id, &form.anzeige_von, &form.anzeige_bis).await?;
    let mut back = list_url(property_id, view);
    if !form.position.is_empty() {
        back.push_str(&format!("&position={}", form.position));
    }
    let positions = model::positions(&**db, property_id).await?;
    let Some(known) = Known::load(&**db, property_id).await? else {
        return Ok(redirect_with(&back, "Die Umsätze sind nicht lesbar."));
    };
    let selected: Option<i32> = form.position.parse().ok();
    let mut changes = Vec::new();
    for position in positions
        .iter()
        .filter(|p| selected.is_none_or(|id| p.id == id))
    {
        let booked = |c: &CostRow| c.transaction_id.and_then(|id| known.bookings.get(&id));
        let mut chain = known.of(position.id, |c| booked(c).is_some());
        let mut pending: Vec<(&CostRow, &(Date, String))> = known
            .costs
            .iter()
            .filter(|c| c.position_id == position.id)
            .filter_map(|c| Some((c, booked(c)?)))
            .collect();
        pending.sort_by_key(|(c, (date, _))| (*date, c.id));
        for (cost, (date, name)) in pending {
            let counterparty = period::counterparty_key(name);
            let (from, to) =
                period::for_payment(position.billing, &chain, *date, cost.amount, &counterparty);
            chain.push(period::Known {
                from,
                to,
                amount: cost.amount,
                counterparty,
            });
            if (from, to) != (cost.from, cost.to) {
                changes.push((cost.id, from, to));
            }
        }
    }
    let tx = db.transaction().await?;
    for (id, from, to) in &changes {
        tx.execute(
            "UPDATE operating_costs.costs SET service_from = $2::text::date,
                 service_to = $3::text::date
             WHERE id = $1",
            &[id, &from.iso(), &to.iso()],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(redirect_with(
        &back,
        &if changes.is_empty() {
            "Alle Leistungszeiträume stimmen schon.".to_owned()
        } else {
            format!("{} Leistungszeiträume neu bestimmt.", changes.len())
        },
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
    "position",
    "von",
    "bis",
    "betrag",
    "rechnung",
    "notiz",
    "umsatz",
    "arbeitskosten",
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
            Cell::Money(cost.labor),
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
        record.set_amount("arbeitskosten", &mut form.arbeitskosten);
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
        let mut inserted = 0;
        for cost in &new {
            if insert_cost(&*tx, cost).await? {
                inserted += 1;
            }
        }
        tx.commit().await?;
        outcome.summary.push(format!(
            "Belege: {}.",
            counts(&[
                (inserted, "neu"),
                (skipped + new.len() - inserted, "schon vorhanden"),
            ])
        ));
    }
    outcome.render("nebenkosten", "Belege importieren", &back)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{calc::MICRO, period::Billing, split::Known};

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn position(id: i32, parent_id: Option<i32>) -> PositionRow {
        PositionRow {
            id,
            name: format!("Position {id}"),
            key: calc::Key::Area,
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

    fn cost(id: i32, position_id: i32, cents: i64, from: &str, to: &str) -> calc::Cost {
        calc::Cost {
            id,
            position_id,
            micro: i128::from(cents) * MICRO,
            from: d(from),
            to: d(to),
        }
    }

    #[test]
    fn split_costs_count_at_the_sub_positions() {
        let positions = [
            position(1, None),
            position(2, Some(1)),
            position(3, Some(1)),
        ];
        let mut costs = vec![
            cost(1, 1, 10_000, "2025-01-01", "2025-06-30"),
            cost(2, 1, 10_000, "2025-07-01", "2025-12-31"),
        ];
        let known = [Known {
            group: 1,
            amount: 10_000,
            date: d("2025-01-01"),
            cost_id: Some(1),
            notice_id: None,
            shares: vec![(2, 7_000 * MICRO), (3, 3_000 * MICRO)],
        }];
        let year = (d("2025-01-01"), d("2025-12-31"));
        let run = |costs: &[calc::Cost]| {
            let expansion = split::expand(costs, &model::parents(&positions), &known);
            summarize(&positions, &expansion, year)
        };
        let (rows, total) = run(&costs);
        assert_eq!(total, 20_000);
        assert_eq!((rows[0].amount.clone(), rows[0].count), (euro(0), 2));
        assert_eq!((rows[1].amount.clone(), rows[1].count), (euro(14_000), 2));
        assert_eq!(rows[2].amount, euro(6_000));
        assert!(rows.iter().all(|row| row.complete && row.open == 0));

        // Ein Beleg ohne Aufteilung bleibt bei der Sammelposition und fehlt den anderen
        costs[1].micro = 12_000 * MICRO;
        let (rows, total) = run(&costs);
        assert_eq!(total, 22_000);
        assert_eq!((rows[0].amount.clone(), rows[0].open), (euro(12_000), 1));
        assert_eq!(
            (rows[1].amount.clone(), rows[1].covered),
            (euro(7_000), 181)
        );
        assert!(rows[0].complete && !rows[1].complete);
    }
}
