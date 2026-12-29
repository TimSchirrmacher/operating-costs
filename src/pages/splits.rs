//! Bescheide von Sammelpositionen (z. B. Grundbesitzabgaben): als PDF oder Foto hochladen, die
//! erkannten Komponenten den Unterpositionen zuordnen, dann die Beträge je Unterposition und
//! Rate prüfen. Der gespeicherte Bescheid teilt Belege über die Summe einer Rate auf
//! (src/split.rs); übrige Belege seines Zeitraums bekommen eine eigene Aufteilung im
//! Verhältnis der Beträge.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use askama::Template;
use axum::{
    Form,
    extract::{Multipart, Path, Query, State},
    response::{IntoResponse, Redirect},
};
use common::{
    documents::{self, Kind, Upload},
    reading::normalize,
    scan,
};
use tokio_postgres::GenericClient;

use super::{
    BASE, ConfirmForm, Fields, NoticeQuery, field, optional_date, parse_date, redirect_with, shares,
};
use crate::{
    bescheid::{self, Topic},
    calc::Key,
    date::Date,
    filters,
    format::{amount_input, euro},
    formula,
    model::{self, Component, Content, Installment, PositionRow, Property, SplitRow},
    split,
    table::{self, Table},
    web::{AppError, BESCHEIDE, PageResult, Shared, render},
};

pub struct Choice {
    pub value: String,
    pub label: String,
}

/// Komponente mit der Wahl ihrer Unterposition
pub struct MappingRow {
    pub index: usize,
    pub label: String,
    pub amount: String,
    pub target: String,
    pub choices: Vec<Choice>,
}

/// Rate des Bescheids
pub struct ColumnView {
    pub index: usize,
    pub due: String,
    pub total: String,
    /// Was der Summe fehlt: "" oder ein Betrag
    pub rest: String,
}

pub struct ShareView {
    pub position_id: i32,
    pub name: String,
    pub cells: Vec<String>,
    pub sum: String,
}

pub struct CostView {
    pub id: i32,
    pub service: String,
    pub amount: String,
    pub text: String,
}

#[derive(Template)]
#[template(path = "split.html")]
struct Page {
    nav: &'static str,
    notice: String,
    errors: Vec<String>,
    property: Property,
    group: PositionRow,
    id: i32,
    confirmed: bool,
    name: String,
    title: String,
    from: String,
    to: String,
    total: String,
    /// Komponenten ohne Unterposition sind noch zuzuordnen
    pending: bool,
    mapping: Vec<MappingRow>,
    free: Vec<Choice>,
    columns: Vec<ColumnView>,
    /// Einer Rate fehlt etwas zur Summe
    left_over: bool,
    rows: Vec<ShareView>,
    /// Zugeordnet zu „nicht umlegen“
    left_out: Vec<String>,
    sum: String,
    /// "ok", "late" (weicht ab) oder leer (kein Gesamtbetrag)
    check: &'static str,
    difference: String,
    costs: Vec<CostView>,
    file: bool,
    file_name: String,
    preview: bool,
    recognized: String,
    /// Läuft die Erkennung noch, steht hier nur ihr Fortschritt
    progress: Option<ProgressView>,
}

/// Eingaben der Aufteilung wie im Formular
struct Inputs {
    title: String,
    from: String,
    to: String,
    total: String,
    /// Je Rate Fälligkeit, Summe und die Beträge der Unterpositionen
    columns: Vec<InputColumn>,
}

#[derive(Default)]
struct InputColumn {
    due: String,
    total: String,
    amounts: Vec<(i32, String)>,
}

impl InputColumn {
    fn is_empty(&self) -> bool {
        self.due.is_empty()
            && self.total.is_empty()
            && self.amounts.iter().all(|(_, amount)| amount.is_empty())
    }

    fn amount(&self, position_id: i32) -> &str {
        self.amounts
            .iter()
            .find(|(id, _)| *id == position_id)
            .map_or("", |(_, amount)| amount)
    }
}

/// Betrag einer Eingabe, ungültige zählen als 0
fn cents(text: &str) -> i64 {
    formula::evaluate(text).ok().flatten().unwrap_or(0)
}

impl Inputs {
    fn from_split(split: &SplitRow, children: &[&PositionRow]) -> Self {
        let filled = |amount: i64| {
            if amount == 0 {
                String::new()
            } else {
                amount_input(amount)
            }
        };
        let columns = split
            .content
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| InputColumn {
                due: column.due.clone().unwrap_or_default(),
                total: filled(column.total),
                amounts: children
                    .iter()
                    .map(|child| {
                        let amount = split
                            .content
                            .rows
                            .iter()
                            .filter(|row| row.position_id() == Some(child.id))
                            .map(|row| row.amount(index))
                            .sum();
                        (child.id, filled(amount))
                    })
                    .collect(),
            })
            .collect();
        Self {
            title: split.title.clone(),
            from: split.from.iso(),
            to: split.to.map(Date::iso).unwrap_or_default(),
            total: split.total.map(amount_input).unwrap_or_default(),
            columns,
        }
    }

    fn from_fields(fields: &Fields, children: &[&PositionRow]) -> Self {
        let count: usize = field(fields, "raten").parse().unwrap_or(0).min(MAX_COLUMNS);
        let text = |name: String| field(fields, &name).trim().to_owned();
        Self {
            title: text("titel".into()),
            from: text("von".into()),
            to: text("bis".into()),
            total: text("gesamt".into()),
            columns: (0..count)
                .map(|c| InputColumn {
                    due: text(format!("faellig_{c}")),
                    total: text(format!("summe_{c}")),
                    amounts: children
                        .iter()
                        .map(|child| (child.id, text(format!("betrag_{}_{c}", child.id))))
                        .collect(),
                })
                .collect(),
        }
    }
}

/// Höchstens so viele Raten hat ein Bescheid
const MAX_COLUMNS: usize = 24;

fn has_children(positions: &[PositionRow], id: i32) -> bool {
    positions.iter().any(|p| p.parent_id == Some(id))
}

/// Kann die Position Unterposition dieser Sammelposition sein (oder ist es schon)?
fn can_join(positions: &[PositionRow], group: &PositionRow, position: &PositionRow) -> bool {
    position.id != group.id
        && (position.parent_id == Some(group.id)
            || (position.parent_id.is_none() && !has_children(positions, position.id)))
}

fn same_topic(name: &str, topic: &Topic) -> bool {
    bescheid::topic_of(name).is_some_and(|t| t.name == topic.name)
}

/// Zwischen den Bezeichnungen mehrerer Komponenten einer Unterposition
const JOIN: &str = " + ";

/// Unterposition für eine Komponente: wie in einem früheren Bescheid dieser Position, sonst
/// eine Unterposition oder freie Position derselben Art, sonst eine neue mit dem Namen der Art.
/// Leer: nicht umlegen.
fn suggest(
    label: &str,
    group: &PositionRow,
    positions: &[PositionRow],
    previous: &[&Component],
) -> String {
    let key = |text: &str| -> String {
        normalize(text)
            .into_iter()
            .filter(char::is_ascii_alphabetic)
            .collect()
    };
    let wanted = key(label);
    // Nach dem Speichern stehen Komponenten derselben Unterposition in einer Zeile
    if let Some(earlier) = previous.iter().find(|earlier| {
        !wanted.is_empty() && earlier.label.split(JOIN).any(|part| key(part) == wanted)
    }) {
        return earlier
            .position_id()
            .filter(|id| positions.iter().any(|p| p.id == *id))
            .map(|id| format!("p{id}"))
            .unwrap_or_default();
    }
    let Some(topic) = bescheid::topic_of(label) else {
        return String::new();
    };
    let candidates = || {
        positions
            .iter()
            .filter(|p| can_join(positions, group, p) && same_topic(&p.name, topic))
    };
    if let Some(child) = candidates()
        .find(|p| p.parent_id == Some(group.id))
        .or_else(|| candidates().next())
    {
        return format!("p{}", child.id);
    }
    if positions.iter().any(|p| p.name == topic.name) {
        // Gibt es schon, gehört aber zu einer anderen Sammelposition
        return String::new();
    }
    format!("neu:{}", topic.name)
}

/// Vorschlag aus dem gelesenen Bescheid
fn propose(
    reading: &bescheid::Reading,
    table: Option<&Table>,
    group: &PositionRow,
    positions: &[PositionRow],
    splits: &[SplitRow],
) -> Content {
    // Frühere Zuordnungen dieser Position, die neuesten zuerst
    let mut earlier: Vec<&SplitRow> = splits
        .iter()
        .filter(|s| s.position_id == group.id && s.confirmed)
        .collect();
    earlier.sort_by_key(|s| std::cmp::Reverse((s.from, s.id)));
    let previous: Vec<&Component> = earlier.iter().flat_map(|s| &s.content.rows).collect();
    let row = |label: &str, amounts: Vec<i64>| Component {
        label: label.to_owned(),
        amounts,
        target: suggest(label, group, positions, &previous),
    };
    let Some(table) = table else {
        return Content {
            columns: vec![Installment {
                due: None,
                total: reading.total.unwrap_or_else(|| reading.sum()),
            }],
            rows: reading
                .components
                .iter()
                .map(|c| row(&c.label, vec![c.amount]))
                .collect(),
        };
    };
    let components: Vec<(String, i64)> = reading
        .components
        .iter()
        .map(|c| (c.label.clone(), c.amount))
        .collect();
    Content {
        columns: table
            .columns
            .iter()
            .map(|column| Installment {
                due: column.due.map(Date::iso),
                total: column.total,
            })
            .collect(),
        rows: table::installments(table, &components)
            .into_iter()
            .map(|r| row(&r.label, r.amounts))
            .collect(),
    }
}

/// Muss die Komponente noch zugeordnet werden?
fn is_pending(row: &Component, group: &PositionRow, positions: &[PositionRow]) -> bool {
    !row.target.is_empty()
        && !row.position_id().is_some_and(|id| {
            positions
                .iter()
                .any(|p| p.id == id && p.parent_id == Some(group.id))
        })
}

/// Eigenständige Positionen, die Unterposition werden können
fn free_positions(group: &PositionRow, positions: &[PositionRow]) -> Vec<Choice> {
    positions
        .iter()
        .filter(|p| p.parent_id.is_none() && can_join(positions, group, p))
        .map(|p| Choice {
            value: format!("p{}", p.id),
            label: format!("{} (wird Unterposition)", p.name),
        })
        .collect()
}

/// Auswahl der Unterposition einer Zeile
fn choices(
    group: &PositionRow,
    positions: &[PositionRow],
    row: &Component,
    news: &BTreeSet<String>,
) -> Vec<Choice> {
    let mut choices = vec![Choice {
        value: String::new(),
        label: "– nicht umlegen –".into(),
    }];
    for position in positions.iter().filter(|p| p.parent_id == Some(group.id)) {
        choices.push(Choice {
            value: format!("p{}", position.id),
            label: position.name.clone(),
        });
    }
    choices.extend(free_positions(group, positions));
    let mut names: BTreeSet<String> = news.clone();
    if let Some(name) = row.target.strip_prefix("neu:") {
        names.insert(name.to_owned());
    }
    match bescheid::topic_of(&row.label) {
        Some(topic) => {
            names.insert(topic.name.to_owned());
        }
        None if !row.label.is_empty() && !row.label.contains('?') => {
            names.insert(row.label.chars().take(100).collect());
        }
        None => {}
    }
    for name in names {
        if positions.iter().any(|p| p.name == name) {
            continue;
        }
        choices.push(Choice {
            value: format!("neu:{name}"),
            label: format!("Neu: {name}"),
        });
    }
    choices
}

async fn page_for(
    db: &impl GenericClient,
    id: i32,
    inputs: Option<Inputs>,
    notice: String,
    errors: Vec<String>,
) -> PageResult {
    let (property_id, split) = model::split(db, id).await?;
    let property = model::property(db, property_id).await?;
    let positions = model::positions(db, property_id).await?;
    let group = positions
        .iter()
        .find(|p| p.id == split.position_id)
        .cloned()
        .ok_or(AppError::NotFound)?;
    let children: Vec<&PositionRow> = positions
        .iter()
        .filter(|p| p.parent_id == Some(group.id))
        .collect();
    let inputs = inputs.unwrap_or_else(|| Inputs::from_split(&split, &children));
    let content = &split.content;

    // Neue Unterpositionen, die eine Zeile vorschlägt, in jeder Zeile wählbar
    let news: BTreeSet<String> = content
        .rows
        .iter()
        .filter_map(|row| row.target.strip_prefix("neu:"))
        .map(str::to_owned)
        .collect();
    let mapping = content
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| MappingRow {
            index,
            label: row.label.clone(),
            amount: euro(row.amounts.iter().sum()),
            target: row.target.clone(),
            choices: choices(&group, &positions, row, &news),
        })
        .collect();
    let left_out: Vec<&Component> = content
        .rows
        .iter()
        .filter(|row| row.target.is_empty())
        .collect();

    let mut sum = 0;
    let columns: Vec<ColumnView> = inputs
        .columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let total = cents(&column.total);
            let parts: i64 = column.amounts.iter().map(|(_, text)| cents(text)).sum();
            sum += if total == 0 { parts } else { total };
            ColumnView {
                index,
                due: column.due.clone(),
                total: column.total.clone(),
                rest: match total - parts {
                    0 => String::new(),
                    _ if total == 0 => String::new(),
                    rest => euro(rest),
                },
            }
        })
        .collect();
    let rows = children
        .iter()
        .map(|child| ShareView {
            position_id: child.id,
            name: child.name.clone(),
            cells: inputs
                .columns
                .iter()
                .map(|column| column.amount(child.id).to_owned())
                .collect(),
            sum: euro(
                inputs
                    .columns
                    .iter()
                    .map(|column| cents(column.amount(child.id)))
                    .sum(),
            ),
        })
        .collect();
    let (check, difference) = match formula::evaluate(&inputs.total).ok().flatten() {
        Some(total) if total == sum => ("ok", String::new()),
        Some(total) => ("late", euro(sum - total)),
        None => ("", String::new()),
    };

    let costs = model::costs(db, property_id).await?;
    let splits = model::splits(db, property_id).await?;
    let known = model::known_splits(db, property_id, &splits).await?;
    let costs = costs
        .iter()
        .filter(|cost| cost.position_id == group.id)
        .filter_map(|cost| {
            let found = split::find(&cost.calc(), &known).filter(|k| k.notice_id == Some(id))?;
            Some(CostView {
                id: cost.id,
                service: format!("{} – {}", cost.from, cost.to),
                amount: euro(cost.amount),
                text: shares::describe(cost, found, &costs, &splits),
            })
        })
        .collect();
    render(&Page {
        nav: "nebenkosten",
        notice,
        errors,
        property,
        id,
        confirmed: split.confirmed,
        name: split.name().to_owned(),
        title: inputs.title,
        from: inputs.from,
        to: inputs.to,
        total: inputs.total,
        pending: content
            .rows
            .iter()
            .any(|row| is_pending(row, &group, &positions)),
        mapping,
        free: free_positions(&group, &positions),
        left_over: columns.iter().any(|c| !c.rest.is_empty()),
        columns,
        rows,
        left_out: left_out
            .iter()
            .map(|row| format!("{} {}", row.label, euro(row.amounts.iter().sum())))
            .collect(),
        sum: euro(sum),
        check,
        difference,
        costs,
        file: !split.file.is_empty(),
        file_name: split.file_name,
        preview: !split.preview.is_empty(),
        recognized: split.recognized,
        progress: split.scanning.then(|| ProgressView::new(id)),
        group,
    })
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<NoticeQuery>,
) -> PageResult {
    let db = state.db().await?;
    let mut notice = query.hinweis;
    if notice.is_empty() {
        let (_, split) = model::split(&**db, id).await?;
        if !split.confirmed && !split.scanning {
            notice = split.scan_note;
        }
    }
    page_for(&**db, id, None, notice, Vec::new()).await
}

/// Sammelposition für einen neuen Bescheid, `Err` mit dem Grund
async fn group_for_upload(
    db: &impl GenericClient,
    position_id: i32,
) -> Result<Result<PositionRow, String>, AppError> {
    let (property_id, position) = model::position(db, position_id).await?;
    if let Some(parent) = position.parent_id {
        let positions = model::positions(db, property_id).await?;
        let name = positions
            .iter()
            .find(|p| p.id == parent)
            .map_or("", |p| p.name.as_str());
        return Ok(Err(format!(
            "{} ist Unterposition von {name}. Den Bescheid bitte bei {name} hochladen.",
            position.name
        )));
    }
    Ok(Ok(position))
}

/// Bescheid ohne Datei, Beträge von Hand
pub async fn create(State(state): State<Shared>, Path(position_id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let back = format!("{BASE}/positionen/{position_id}");
    let group = match group_for_upload(&**db, position_id).await? {
        Ok(group) => group,
        Err(message) => return Ok(redirect_with(&back, &message)),
    };
    let today = model::today(&**db).await?;
    let id: i32 = db
        .query_one(
            "INSERT INTO operating_costs.splits (position_id, title, valid_from, reading)
             VALUES ($1, $2, $3::text::date, '{\"columns\": [{}]}') RETURNING id",
            &[
                &group.id,
                &format!("Bescheid {}", today.year),
                &format!("{}-01-01", today.year),
            ],
        )
        .await?
        .get(0);
    Ok(redirect_with(
        &format!("{BASE}/bescheide/{id}"),
        "Bitte die Beträge laut Bescheid eintragen.",
    ))
}

pub async fn upload(
    State(state): State<Shared>,
    Path(position_id): Path<i32>,
    mut multipart: Multipart,
) -> PageResult {
    let back = format!("{BASE}/positionen/{position_id}");
    let mut upload = Ok(None);
    while let Some(part) = multipart.next_field().await? {
        if part.name() == Some("datei") {
            upload = documents::read_upload(part).await?;
        }
    }
    let Upload {
        name: file_name,
        kind,
        bytes,
    } = match upload {
        Ok(Some(upload)) => upload,
        Ok(None) => return Ok(redirect_with(&back, "Bitte eine Datei auswählen.")),
        Err(message) => return Ok(redirect_with(&back, &message)),
    };
    let db = state.db().await?;
    let group = match group_for_upload(&**db, position_id).await? {
        Ok(group) => group,
        Err(message) => return Ok(redirect_with(&back, &message)),
    };
    let today = model::today(&**db).await?;
    let title = file_name
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem)
        .trim()
        .chars()
        .take(120)
        .collect::<String>();
    let id: i32 = db
        .query_one(
            "INSERT INTO operating_costs.splits
                 (position_id, title, valid_from, file_name, reading)
             VALUES ($1, $2, $3::text::date, $4, '{\"columns\": [{}]}') RETURNING id",
            &[
                &group.id,
                &title,
                &format!("{}-01-01", today.year),
                &file_name,
            ],
        )
        .await?
        .get(0);
    let file = format!("{BESCHEIDE}/{id:05}.{}", kind.extension());
    state.files.save_file(&file, &bytes).await?;
    db.execute(
        "UPDATE operating_costs.splits SET file = $2 WHERE id = $1",
        &[&id, &file],
    )
    .await?;
    start(&state, id).await?;
    Ok(Redirect::to(&format!("{BASE}/bescheide/{id}")).into_response())
}

/// Liest die Datei erneut, etwa nach einer verbesserten Erkennung
pub async fn rescan(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    start(&state, id).await?;
    Ok(Redirect::to(&format!("{BASE}/bescheide/{id}")).into_response())
}

/// Laufende Erkennungen: erledigte Schritte und wie viele es höchstens sind
static RUNNING: LazyLock<Mutex<HashMap<i32, (usize, usize)>>> = LazyLock::new(Mutex::default);

fn running() -> MutexGuard<'static, HashMap<i32, (usize, usize)>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Beendet eine Datei den Service, wird sie nach dem Neustart nur noch einmal versucht
const MAX_ATTEMPTS: i16 = 2;
const UNREADABLE: &str = "Der Bescheid ließ sich nicht lesen. Bitte die Beträge eintragen.";

/// Startet das Lesen im Hintergrund, die Seite fragt den Stand ab
async fn start(state: &Shared, id: i32) -> Result<(), AppError> {
    let db = state.db().await?;
    db.execute(
        "UPDATE operating_costs.splits SET scanning = true, scan_note = '', scan_attempts = 0
         WHERE id = $1",
        &[&id],
    )
    .await?;
    if running().insert(id, (0, 0)).is_some() {
        return Ok(());
    }
    let state = state.clone();
    tokio::spawn(async move { work(&state, id).await });
    Ok(())
}

/// Liest den Bescheid und hält das Ergebnis fest, auch wenn es ein Fehler ist
async fn work(state: &Shared, id: i32) {
    let note = match read_file(state, id).await {
        Ok(note) => note,
        Err(error) => {
            if let AppError::Internal(error) = error {
                eprintln!("Bescheid {id} nicht gelesen: {error:#}");
            }
            UNREADABLE.to_owned()
        }
    };
    if let Err(error) = finish(state, id, &note).await {
        eprintln!("Bescheid {id}: {error:?}");
    }
    running().remove(&id);
}

async fn finish(state: &Shared, id: i32, note: &str) -> Result<(), AppError> {
    state
        .db()
        .await?
        .execute(
            "UPDATE operating_costs.splits SET scanning = false, scan_note = $2 WHERE id = $1",
            &[&id, &note],
        )
        .await?;
    Ok(())
}

/// Nach einem Neustart: unterbrochene Erkennungen noch einmal, eine nach der anderen. So zählt der
/// Versuch nur für die Datei, die den Service beendet, und nicht für die daneben.
pub fn resume(state: Shared) {
    tokio::spawn(async move {
        if let Err(error) = resume_all(&state).await {
            eprintln!("Unterbrochene Erkennungen nicht fortgesetzt: {error:?}");
        }
    });
}

async fn resume_all(state: &Shared) -> Result<(), AppError> {
    let mut last = 0;
    loop {
        let next = state
            .db()
            .await?
            .query_opt(
                "SELECT id, scan_attempts FROM operating_costs.splits
                 WHERE scanning AND id > $1 ORDER BY id LIMIT 1",
                &[&last],
            )
            .await?;
        let Some(row) = next else {
            return Ok(());
        };
        last = row.get(0);
        if running().contains_key(&last) {
            // Inzwischen über die Seite neu gestartet
            continue;
        }
        if row.get::<_, i16>(1) >= MAX_ATTEMPTS {
            eprintln!(
                "Bescheid {last} hat den Service mehrmals beendet und wird nicht mehr gelesen"
            );
            finish(state, last, UNREADABLE).await?;
            continue;
        }
        running().insert(last, (0, 0));
        work(state, last).await;
    }
}

async fn read_file(state: &Shared, id: i32) -> Result<String, AppError> {
    let db = state.db().await?;
    // Vor dem Lesen gezählt: Danach käme es bei einem Absturz nicht mehr dazu
    db.execute(
        "UPDATE operating_costs.splits SET scan_attempts = scan_attempts + 1 WHERE id = $1",
        &[&id],
    )
    .await?;
    let (_, split) = model::split(&**db, id).await?;
    let Some(bytes) = state.files.read_file(&split.file).await? else {
        return Ok("Die Datei des Bescheids fehlt.".to_owned());
    };
    // Die Verbindung nicht über die ganze Erkennung halten
    drop(db);
    recognize(state, id, bytes).await
}

#[derive(Template)]
#[template(path = "scan_progress.html")]
struct ProgressView {
    id: i32,
    done: usize,
    steps: usize,
    text: String,
}

impl ProgressView {
    fn new(id: i32) -> Self {
        let (done, steps) = running().get(&id).copied().unwrap_or_default();
        Self {
            id,
            done,
            steps,
            text: match done {
                0 => {
                    "Das dauert meist einige Sekunden. Danach erscheint hier der Vorschlag.".into()
                }
                _ => format!(
                    "Die Beträge gehen noch nicht auf, das Bild wird in anderer Größe gelesen \
                     (Schritt {} von höchstens {steps}).",
                    done + 1
                ),
            },
        }
    }
}

/// Fortschritt für die wartende Seite. Ist der Bescheid gelesen, lädt htmx die Seite neu.
pub async fn progress(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let (_, split) = model::split(&**db, id).await?;
    if split.scanning {
        return render(&ProgressView::new(id));
    }
    Ok(([("HX-Refresh", "true")], "").into_response())
}

/// Texterkennung: legt Vorschaubild, gelesenen Text und den Vorschlag als Entwurf ab
async fn recognize(state: &Shared, id: i32, bytes: Vec<u8>) -> Result<String, AppError> {
    let report = Box::new(move |done, steps| {
        if let Some(entry) = running().get_mut(&id) {
            *entry = (done, steps);
        }
    });
    let scanned = match scan::read(bytes, table::reader(), report).await {
        Ok(scanned) => scanned,
        Err(message) => {
            return Ok(format!(
                "Kein Text erkannt: {message} Bitte die Beträge eintragen."
            ));
        }
    };
    let preview = match &scanned.preview {
        Some(jpeg) => {
            let name = format!("{BESCHEIDE}/{id:05}-vorschau.jpg");
            state.files.save_file(&name, jpeg).await?;
            name
        }
        None => String::new(),
    };
    let mut reading = bescheid::read(&scanned.rows);
    let table =
        table::of_scan(&scanned).or_else(|| table::from_list(&scanned.rows, reading.total?));
    // Der Bescheid gilt für das Jahr seiner Fälligkeiten
    let year = table
        .iter()
        .flat_map(|t| &t.columns)
        .filter_map(|c| c.due)
        .map(|due| due.year)
        .min();
    if let Some(year) = year.filter(|year| reading.from.is_none_or(|from| from.year != *year)) {
        reading.from = Date::new(year, 1, 1);
        reading.to = Date::new(year, 12, 31);
    }
    let db = &**state.db().await?;
    let (property_id, split) = model::split(db, id).await?;
    let positions = model::positions(db, property_id).await?;
    let splits = model::splits(db, property_id).await?;
    let group = positions
        .iter()
        .find(|p| p.id == split.position_id)
        .ok_or(AppError::NotFound)?;
    let content = propose(&reading, table.as_ref(), group, &positions, &splits);
    db.execute(
        "UPDATE operating_costs.splits SET
             title = CASE WHEN $2 = '' THEN title ELSE $2 END,
             valid_from = coalesce($3::text::date, valid_from),
             valid_to = coalesce($4::text::date, valid_to),
             total = coalesce(round($5::bigint / 100.0, 2), total),
             recognized = $6, preview = $7, reading = $8, confirmed = false
         WHERE id = $1",
        &[
            &id,
            &reading.title,
            &reading.from.map(Date::iso),
            &reading.to.map(Date::iso),
            &reading.total,
            &scanned.rows.join("\n"),
            &preview,
            &serde_json::to_value(&content)?,
        ],
    )
    .await?;
    let source = if scanned.from_text {
        "Aus dem Text der PDF"
    } else {
        "Texterkennung"
    };
    if let Some(table) = &table {
        let sum: i64 = table.columns.iter().map(|c| c.total).sum();
        let hint = if table.consistent && reading.total.is_none_or(|total| total == sum) {
            "Alle Summen gehen auf. Bitte prüfen und speichern."
        } else {
            "Die Summen gehen nicht auf, bitte die Beträge mit dem Bescheid vergleichen."
        };
        return Ok(format!(
            "{source}: {} Raten mit {} Komponenten, zusammen {}. {hint}",
            table.columns.len(),
            content.rows.len(),
            euro(sum)
        ));
    }
    Ok(match (content.rows.len(), reading.total) {
        (0, _) => format!(
            "{source}: keine Komponenten gefunden. Bitte die Beträge laut Bescheid eintragen."
        ),
        (count, Some(total)) if total == reading.sum() => format!(
            "{source}: {count} Komponenten, zusammen {} wie der Gesamtbetrag. Bitte prüfen und \
             speichern.",
            euro(total)
        ),
        (count, Some(total)) => format!(
            "{source}: {count} Komponenten, zusammen {}, laut Bescheid {}. Bitte die Beträge \
             mit dem Bescheid vergleichen.",
            euro(reading.sum()),
            euro(total)
        ),
        (count, None) => format!(
            "{source}: {count} Komponenten, zusammen {}. Bitte prüfen und speichern.",
            euro(reading.sum())
        ),
    })
}

/// Geprüfte Eingaben
struct Valid {
    title: String,
    from: Date,
    to: Option<Date>,
    total: Option<i64>,
    columns: Vec<ValidColumn>,
}

struct ValidColumn {
    /// Nummer im Formular
    index: usize,
    due: Option<Date>,
    total: i64,
    amounts: Vec<(i32, i64)>,
}

fn validate(
    inputs: &Inputs,
    children: &[&PositionRow],
    left_out: impl Fn(usize) -> i64,
) -> Result<Valid, Vec<String>> {
    let mut errors = Vec::new();
    let from = parse_date(&inputs.from, "Gilt ab")
        .map_err(|e| errors.push(e))
        .ok();
    let to = optional_date(&inputs.to, "Bis").unwrap_or_else(|e| {
        errors.push(e);
        None
    });
    if let (Some(from), Some(to)) = (from, to)
        && to < from
    {
        errors.push("„Bis“ liegt vor „Gilt ab“.".into());
    }
    let mut amount = |text: &str, place: &str| match formula::evaluate(text) {
        Ok(Some(amount)) if amount < 0 => {
            errors.push(format!("{place}: Der Betrag darf nicht negativ sein."));
            None
        }
        Ok(amount) => amount,
        Err(message) => {
            errors.push(format!("{place}: {message}"));
            None
        }
    };
    let total = amount(&inputs.total, "Gesamtbetrag");
    let mut columns = Vec::new();
    let mut more = Vec::new();
    let several = inputs.columns.len() > 1;
    for (index, column) in inputs.columns.iter().enumerate() {
        if column.is_empty() {
            continue;
        }
        let place = |what: &str| {
            if several {
                format!("Rate {}, {what}", index + 1)
            } else {
                what.to_owned()
            }
        };
        let amounts: Vec<(i32, i64)> = children
            .iter()
            .filter_map(|child| {
                amount(column.amount(child.id), &place(&child.name)).map(|a| (child.id, a))
            })
            .collect();
        let parts: i64 = amounts.iter().map(|(_, amount)| amount).sum();
        let sum = amount(&column.total, &place("Summe")).unwrap_or_else(|| parts + left_out(index));
        let due = optional_date(&column.due, &place("fällig")).unwrap_or_else(|e| {
            more.push(e);
            None
        });
        if parts > sum {
            more.push(place(&format!(
                "Unterpositionen: Zusammen {}, das ist mehr als die Summe {}.",
                euro(parts),
                euro(sum)
            )));
        }
        if sum > 0 {
            columns.push(ValidColumn {
                index,
                due,
                total: sum,
                amounts,
            });
        }
    }
    errors.extend(more);
    if errors.is_empty()
        && columns
            .iter()
            .all(|c| c.amounts.iter().all(|(_, amount)| *amount == 0))
    {
        errors.push("Bitte mindestens einen Betrag eintragen.".into());
    }
    match (errors.is_empty(), from) {
        (true, Some(from)) => Ok(Valid {
            title: inputs.title.chars().take(200).collect(),
            from,
            to,
            total,
            columns,
        }),
        _ => Err(errors),
    }
}

pub async fn save(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let (property_id, split) = model::split(&**db, id).await?;
    let positions = model::positions(&**db, property_id).await?;
    let children: Vec<&PositionRow> = positions
        .iter()
        .filter(|p| p.parent_id == Some(split.position_id))
        .collect();
    let mut inputs = Inputs::from_fields(&fields, &children);
    match field(&fields, "aktion") {
        "pruefen" => {
            let notice = "Neu gerechnet, noch nicht gespeichert.".to_owned();
            return page_for(&**db, id, Some(inputs), notice, Vec::new()).await;
        }
        "rate" => {
            if inputs.columns.len() < MAX_COLUMNS {
                inputs.columns.push(InputColumn::default());
            }
            let notice = "Rate hinzugefügt, noch nicht gespeichert.".to_owned();
            return page_for(&**db, id, Some(inputs), notice, Vec::new()).await;
        }
        _ => {}
    }
    let ignored: Vec<&Component> = split
        .content
        .rows
        .iter()
        .filter(|row| row.target.is_empty())
        .collect();
    let left_out = |column: usize| ignored.iter().map(|row| row.amount(column)).sum();
    let valid = match validate(&inputs, &children, left_out) {
        Ok(valid) => valid,
        Err(errors) => return page_for(&**db, id, Some(inputs), String::new(), errors).await,
    };
    let mut content = Content {
        columns: valid
            .columns
            .iter()
            .map(|column| Installment {
                due: column.due.map(Date::iso),
                total: column.total,
            })
            .collect(),
        rows: Vec::new(),
    };
    for child in &children {
        let labels: Vec<&str> = split
            .content
            .rows
            .iter()
            .filter(|row| row.position_id() == Some(child.id))
            .map(|row| row.label.as_str())
            .collect();
        content.rows.push(Component {
            label: if labels.is_empty() {
                child.name.clone()
            } else {
                labels.join(JOIN)
            },
            amounts: valid
                .columns
                .iter()
                .map(|column| {
                    column
                        .amounts
                        .iter()
                        .find(|(id, _)| *id == child.id)
                        .map_or(0, |(_, amount)| *amount)
                })
                .collect(),
            target: format!("p{}", child.id),
        });
    }
    content.rows.extend(ignored.iter().map(|row| Component {
        amounts: valid.columns.iter().map(|c| row.amount(c.index)).collect(),
        ..(*row).clone()
    }));
    let tx = db.transaction().await?;
    tx.execute(
        "UPDATE operating_costs.splits SET title = $2, valid_from = $3::text::date,
             valid_to = $4::text::date, total = round($5::bigint / 100.0, 2), reading = $6,
             confirmed = true
         WHERE id = $1",
        &[
            &id,
            &valid.title,
            &valid.from.iso(),
            &valid.to.map(Date::iso),
            &valid.total,
            &serde_json::to_value(&content)?,
        ],
    )
    .await?;
    let applied = shares::apply(&*tx, property_id, id).await?;
    tx.commit().await?;
    let mut notice = "Bescheid gespeichert.".to_owned();
    if applied.matching > 0 {
        notice.push_str(&format!(
            " Belege über die Summe einer Rate: {}.",
            applied.matching
        ));
    }
    if applied.proportional > 0 {
        notice.push_str(&format!(
            " Im Verhältnis der Beträge aufgeteilt: {}.",
            applied.proportional
        ));
    }
    if applied.matching + applied.proportional == 0 {
        notice.push_str(" Passende Belege gibt es noch nicht.");
    }
    Ok(redirect_with(&format!("{BASE}/bescheide/{id}"), &notice))
}

/// Legt eine Unterposition an oder ordnet eine vorhandene Position ein. `target` wie in
/// [`Component`], leer für keine.
async fn join(
    db: &impl GenericClient,
    property_id: i32,
    group: &PositionRow,
    positions: &mut Vec<PositionRow>,
    target: &str,
) -> Result<Result<Option<i32>, String>, AppError> {
    let position_id = if target.is_empty() {
        return Ok(Ok(None));
    } else if let Some(name) = target.strip_prefix("neu:") {
        let name = name.trim();
        match positions.iter().find(|p| p.name == name) {
            Some(existing) => existing.id,
            None => {
                let topic = bescheid::topic_of(name);
                // hinter die vorhandenen Unterpositionen, in der Reihenfolge des Bescheids
                let sort = positions
                    .iter()
                    .filter(|p| p.parent_id == Some(group.id))
                    .map(|p| p.sort)
                    .fold(group.sort, i32::max)
                    + 1;
                let id: i32 = db
                    .query_one(
                        "INSERT INTO operating_costs.positions
                             (property_id, name, key, cost_type, sort, billing, parent_id)
                         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
                        &[
                            &property_id,
                            &name,
                            &Key::Area.code(),
                            &topic.map(|t| t.cost_type),
                            &sort,
                            &group.billing.code(),
                            &group.id,
                        ],
                    )
                    .await?
                    .get(0);
                positions.push(PositionRow {
                    id,
                    name: name.to_owned(),
                    key: Key::Area,
                    meter_kind: String::new(),
                    meter_unit: "m³".into(),
                    cost_type: topic.map(|t| t.cost_type),
                    category_ids: Vec::new(),
                    sort,
                    note: String::new(),
                    billing: group.billing,
                    parent_id: Some(group.id),
                    labor_kind: None,
                    labor_percent: None,
                });
                return Ok(Ok(Some(id)));
            }
        }
    } else {
        match target.strip_prefix('p').and_then(|id| id.parse().ok()) {
            Some(id) => id,
            None => return Ok(Err("Bitte eine Unterposition wählen.".into())),
        }
    };
    let Some(position) = positions.iter().find(|p| p.id == position_id) else {
        return Ok(Err("Die Kostenposition gibt es nicht mehr.".into()));
    };
    if !can_join(positions, group, position) {
        return Ok(Err(format!(
            "{} kann nicht Unterposition von {} sein: sie ist es schon bei einer anderen \
             Position, hat selbst Unterpositionen oder ist die Sammelposition.",
            position.name, group.name
        )));
    }
    if position.parent_id.is_none() {
        db.execute(
            "UPDATE operating_costs.positions SET parent_id = $2 WHERE id = $1",
            &[&position_id, &group.id],
        )
        .await?;
        if let Some(p) = positions.iter_mut().find(|p| p.id == position_id) {
            p.parent_id = Some(group.id);
        }
    }
    Ok(Ok(Some(position_id)))
}

/// Ordnet den Komponenten Unterpositionen zu und legt neue an
pub async fn map(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let (property_id, split) = model::split(&**db, id).await?;
    let tx = db.transaction().await?;
    let mut positions = model::positions(&*tx, property_id).await?;
    let group = positions
        .iter()
        .find(|p| p.id == split.position_id)
        .cloned()
        .ok_or(AppError::NotFound)?;
    let before = positions.len();
    let mut errors = Vec::new();
    if group.parent_id.is_some() {
        errors.push(format!(
            "{} ist selbst Unterposition und kann nicht aufgeteilt werden.",
            group.name
        ));
    }
    let mut content = split.content.clone();
    for (index, row) in content.rows.iter_mut().enumerate() {
        let target = field(&fields, &format!("ziel_{index}"));
        match join(&*tx, property_id, &group, &mut positions, target).await? {
            Ok(position_id) => {
                row.target = position_id.map(|id| format!("p{id}")).unwrap_or_default();
            }
            Err(message) => errors.push(format!("{}: {message}", row.label)),
        }
    }
    // Eine Unterposition, die im Bescheid nicht erkannt ist
    let name = field(&fields, "neu").trim();
    let more = [
        field(&fields, "weitere").to_owned(),
        if name.is_empty() {
            String::new()
        } else {
            format!("neu:{}", name.chars().take(100).collect::<String>())
        },
    ];
    for target in &more {
        if let Err(message) = join(&*tx, property_id, &group, &mut positions, target).await? {
            errors.push(message);
        }
    }
    if !errors.is_empty() {
        drop(tx);
        return page_for(&**db, id, None, String::new(), errors).await;
    }
    tx.execute(
        "UPDATE operating_costs.splits SET reading = $2 WHERE id = $1",
        &[&id, &serde_json::to_value(&content)?],
    )
    .await?;
    tx.commit().await?;
    let created: Vec<&str> = positions[before..]
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    Ok(redirect_with(
        &format!("{BASE}/bescheide/{id}"),
        &if created.is_empty() {
            "Zuordnung gespeichert. Bitte die Beträge prüfen und speichern.".to_owned()
        } else {
            format!(
                "Neue Unterpositionen: {}. Verteilt wird nach Wohnfläche, Schlüssel und \
                 Kostenart bitte dort prüfen.",
                created.join(", ")
            )
        },
    ))
}

pub async fn delete(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(form): Form<ConfirmForm>,
) -> PageResult {
    let db = state.db().await?;
    let (_, split) = model::split(&**db, id).await?;
    if form.bestaetigt != "ja" {
        return page_for(
            &**db,
            id,
            None,
            String::new(),
            vec!["Zum Löschen bitte „Bescheid löschen“ ankreuzen.".into()],
        )
        .await;
    }
    db.execute("DELETE FROM operating_costs.splits WHERE id = $1", &[&id])
        .await?;
    for file in [&split.file, &split.preview] {
        if let Err(error) = state.files.delete_file(file).await {
            eprintln!("Datei {file} nicht gelöscht: {error:#}");
        }
    }
    Ok(redirect_with(
        &format!("{BASE}/positionen/{}", split.position_id),
        &format!("Bescheid {} gelöscht.", split.title),
    ))
}

/// Dateien der Bescheide einer Position, vor dem Löschen der Position
pub async fn delete_files(state: &Shared, splits: &[SplitRow]) {
    for split in splits {
        for file in [&split.file, &split.preview] {
            if let Err(error) = state.files.delete_file(file).await {
                eprintln!("Datei {file} nicht gelöscht: {error:#}");
            }
        }
    }
}

async fn file_response(state: &Shared, id: i32, preview: bool) -> PageResult {
    let db = state.db().await?;
    let (_, split) = model::split(&**db, id).await?;
    let name = if preview { &split.preview } else { &split.file };
    if name.is_empty() {
        return Err(AppError::NotFound);
    }
    let content = state
        .files
        .read_file(name)
        .await?
        .ok_or(AppError::NotFound)?;
    let fallback = name.rsplit('/').next().unwrap_or("bescheid");
    let file_name = if preview { "" } else { &split.file_name };
    Ok(documents::inline(
        file_name,
        fallback,
        Kind::of_file(name),
        content,
    ))
}

pub async fn file(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    file_response(&state, id, false).await
}

pub async fn preview(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    file_response(&state, id, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::period::Billing;

    fn position(id: i32, name: &str, parent_id: Option<i32>) -> PositionRow {
        PositionRow {
            id,
            name: name.into(),
            key: Key::Area,
            meter_kind: String::new(),
            meter_unit: "m³".into(),
            cost_type: None,
            category_ids: Vec::new(),
            sort: 100,
            note: String::new(),
            billing: Billing::Quarterly,
            parent_id,
            labor_kind: None,
            labor_percent: None,
        }
    }

    #[test]
    fn suggests_sub_positions() {
        let positions = vec![
            position(1, "Grundbesitzabgaben", None),
            position(2, "Grundsteuer", Some(1)),
            position(3, "Niederschlagwasser", None),
            position(4, "Versicherung", None),
            position(5, "Kanal", None),
            position(6, "Straßenreinigung", Some(5)),
        ];
        let group = &positions[0];
        let earlier = |label: &str, target: &str| Component {
            label: label.into(),
            amounts: vec![1_907],
            target: target.into(),
        };
        let first = earlier("S2 Straßenreinig. & Winterdienst", "");
        let second = earlier("60-Liter-Behälter + Biotonne", "p4");
        let suggest = |label: &str| suggest(label, group, &positions, &[&first, &second]);
        // Unterposition derselben Art
        assert_eq!(suggest("Grundsteuer B"), "p2");
        // Freie Position derselben Art wird Unterposition
        assert_eq!(suggest("Niederschlagswasser (qm)"), "p3");
        // Neue Unterposition mit dem Namen der Art
        assert_eq!(suggest("Restmüll"), "neu:Abfallgebühren");
        // Wie im letzten Bescheid, dort zusammen mit anderen in einer Zeile
        assert_eq!(suggest("Biotonne"), "p4");
        // Wie im letzten Bescheid, auch "nicht umlegen"
        assert_eq!(suggest("S2 Straßenreinig. & Winterdienst"), "");
        // Unbekannt: nicht umlegen
        assert_eq!(suggest("Säumniszuschlag"), "");
    }
}
