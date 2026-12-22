//! Bescheide von Sammelpositionen (z. B. Grundbesitzabgaben): als PDF oder Foto hochladen, die
//! erkannten Komponenten prüfen und korrigieren, jeder eine Unterposition zuordnen. Erst der
//! gespeicherte Bescheid teilt die Belege der Sammelposition auf (src/split.rs).

use std::{
    collections::{BTreeSet, HashMap},
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use askama::Template;
use axum::{
    Form,
    extract::{Multipart, Path, Query, State},
    http::header,
    response::{IntoResponse, Redirect},
};
use tokio_postgres::GenericClient;

use super::{
    BASE, ConfirmForm, Fields, NoticeQuery, field, optional_date, parse_date, redirect_with,
};
use crate::{
    bescheid::{self, Topic},
    calc::Key,
    date::Date,
    filters,
    format::{amount_input, euro},
    formula,
    model::{self, DraftShare, PositionRow, Property, ShareRow, SplitRow},
    scan::{self, Kind},
    web::{AppError, BESCHEIDE, PageResult, Shared, render},
};

/// Leere Zeilen unter den Komponenten, für fehlende
const EXTRA_ROWS: usize = 3;

pub struct Choice {
    pub value: String,
    pub label: String,
}

pub struct RowView {
    pub index: usize,
    pub label: String,
    pub amount: String,
    pub target: String,
    pub choices: Vec<Choice>,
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
    draft: bool,
    title: String,
    from: String,
    to: String,
    total: String,
    rows: Vec<RowView>,
    count: usize,
    sum: String,
    /// "ok", "late" (weicht ab) oder leer (kein Gesamtbetrag)
    check: &'static str,
    difference: String,
    file: bool,
    file_name: String,
    preview: bool,
    recognized: String,
    /// Läuft die Erkennung noch, steht hier nur ihr Fortschritt
    progress: Option<ProgressView>,
}

/// Eingaben wie im Formular
struct Inputs {
    title: String,
    from: String,
    to: String,
    total: String,
    rows: Vec<DraftShare>,
}

impl Inputs {
    fn from_split(split: &SplitRow) -> Self {
        let rows = match &split.draft {
            Some(draft) => draft.clone(),
            None => split
                .shares
                .iter()
                .map(|share| DraftShare {
                    label: share.label.clone(),
                    amount: amount_input(share.amount),
                    target: share
                        .position_id
                        .map(|id| format!("p{id}"))
                        .unwrap_or_default(),
                })
                .collect(),
        };
        Self {
            title: split.title.clone(),
            from: split.from.iso(),
            to: split.to.map(Date::iso).unwrap_or_default(),
            total: split.total.map(amount_input).unwrap_or_default(),
            rows,
        }
    }

    fn from_fields(fields: &Fields) -> Self {
        let count: usize = field(fields, "zeilen").parse().unwrap_or(0).min(200);
        Self {
            title: field(fields, "titel").trim().to_owned(),
            from: field(fields, "von").to_owned(),
            to: field(fields, "bis").to_owned(),
            total: field(fields, "gesamt").trim().to_owned(),
            rows: (0..count)
                .map(|i| DraftShare {
                    label: field(fields, &format!("bez_{i}")).trim().to_owned(),
                    amount: field(fields, &format!("betrag_{i}")).trim().to_owned(),
                    target: field(fields, &format!("ziel_{i}")).to_owned(),
                })
                .filter(|row| !row.label.is_empty() || !row.amount.is_empty())
                .collect(),
        }
    }
}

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

/// Unterposition für eine Komponente: wie in einem früheren Bescheid dieser Position, sonst
/// eine Unterposition oder freie Position derselben Art, sonst eine neue mit dem Namen der Art.
/// Leer: nicht umlegen.
fn suggest(
    label: &str,
    group: &PositionRow,
    positions: &[PositionRow],
    previous: &[&ShareRow],
) -> String {
    let key = |text: &str| -> String {
        bescheid::normalize(text)
            .into_iter()
            .filter(char::is_ascii_alphabetic)
            .collect()
    };
    if let Some(share) = previous
        .iter()
        .find(|share| !key(label).is_empty() && key(&share.label) == key(label))
    {
        return share
            .position_id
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
    group: &PositionRow,
    positions: &[PositionRow],
    splits: &[SplitRow],
) -> Vec<DraftShare> {
    // Frühere Zuordnungen dieser Position, die neuesten zuerst
    let mut earlier: Vec<&SplitRow> = splits
        .iter()
        .filter(|s| s.position_id == group.id && s.draft.is_none())
        .collect();
    earlier.sort_by_key(|s| std::cmp::Reverse((s.from, s.id)));
    let previous: Vec<&ShareRow> = earlier.iter().flat_map(|s| s.shares.iter()).collect();
    reading
        .components
        .iter()
        .map(|component| DraftShare {
            label: component.label.clone(),
            amount: amount_input(component.amount),
            target: suggest(&component.label, group, positions, &previous),
        })
        .collect()
}

/// Auswahl der Unterposition einer Zeile
fn choices(
    group: &PositionRow,
    positions: &[PositionRow],
    row: &DraftShare,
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
    for position in positions
        .iter()
        .filter(|p| p.parent_id.is_none() && can_join(positions, group, p))
    {
        choices.push(Choice {
            value: format!("p{}", position.id),
            label: format!("{} (wird Unterposition)", position.name),
        });
    }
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
    let inputs = inputs.unwrap_or_else(|| Inputs::from_split(&split));
    // Neue Unterpositionen, die eine Zeile vorschlägt, in jeder Zeile wählbar
    let news: BTreeSet<String> = inputs
        .rows
        .iter()
        .filter_map(|row| row.target.strip_prefix("neu:"))
        .map(str::to_owned)
        .collect();
    let mut rows: Vec<DraftShare> = inputs.rows;
    rows.extend((0..EXTRA_ROWS).map(|_| DraftShare::default()));
    let sum: i64 = rows
        .iter()
        .filter_map(|row| formula::evaluate(&row.amount).ok().flatten())
        .sum();
    let total = formula::evaluate(&inputs.total).ok().flatten();
    let (check, difference) = match total {
        Some(total) if total == sum => ("ok", String::new()),
        Some(total) => ("late", euro(sum - total)),
        None => ("", String::new()),
    };
    let views: Vec<RowView> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| RowView {
            index,
            label: row.label.clone(),
            amount: row.amount.clone(),
            target: row.target.clone(),
            choices: choices(&group, &positions, row, &news),
        })
        .collect();
    render(&Page {
        nav: "nebenkosten",
        notice,
        errors,
        property,
        id,
        draft: split.draft.is_some(),
        title: inputs.title,
        from: inputs.from,
        to: inputs.to,
        total: inputs.total,
        count: views.len(),
        rows: views,
        sum: euro(sum),
        check,
        difference,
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
        if split.draft.is_some() && !split.scanning {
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

/// Bescheid ohne Datei, Komponenten von Hand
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
            "INSERT INTO operating_costs.splits (position_id, title, valid_from, draft)
             VALUES ($1, $2, $3::text::date, '[]') RETURNING id",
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
        "Bitte die Komponenten des Bescheids eintragen.",
    ))
}

pub async fn upload(
    State(state): State<Shared>,
    Path(position_id): Path<i32>,
    mut multipart: Multipart,
) -> PageResult {
    let back = format!("{BASE}/positionen/{position_id}");
    let mut upload: Option<(String, Vec<u8>)> = None;
    while let Some(part) = multipart.next_field().await? {
        if part.name() == Some("datei") {
            let name = part.file_name().unwrap_or_default().to_owned();
            upload = Some((name, part.bytes().await?.to_vec()));
        }
    }
    let Some((file_name, bytes)) = upload.filter(|(_, bytes)| !bytes.is_empty()) else {
        return Ok(redirect_with(&back, "Bitte eine Datei auswählen."));
    };
    if bytes.len() > scan::FILE_LIMIT {
        return Ok(redirect_with(&back, "Die Datei ist größer als 25 MB."));
    }
    let Some(kind) = Kind::detect(&bytes) else {
        return Ok(redirect_with(&back, scan::UNSUPPORTED));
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
                 (position_id, title, valid_from, file_name, draft)
             VALUES ($1, $2, $3::text::date, $4, '[]') RETURNING id",
            &[
                &group.id,
                &title,
                &format!("{}-01-01", today.year),
                &file_name.chars().take(200).collect::<String>(),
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

/// Startet das Lesen im Hintergrund, die Seite fragt den Stand ab
async fn start(state: &Shared, id: i32) -> Result<(), AppError> {
    let db = state.db().await?;
    db.execute(
        "UPDATE operating_costs.splits SET scanning = true, scan_note = '' WHERE id = $1",
        &[&id],
    )
    .await?;
    if running().insert(id, (0, 0)).is_some() {
        return Ok(());
    }
    let state = state.clone();
    tokio::spawn(async move {
        let note = match read_file(&state, id).await {
            Ok(note) => note,
            Err(error) => {
                if let AppError::Internal(error) = error {
                    eprintln!("Bescheid {id} nicht gelesen: {error:#}");
                }
                "Der Bescheid ließ sich nicht lesen. Bitte die Komponenten eintragen.".to_owned()
            }
        };
        if let Ok(db) = state.db().await
            && let Err(error) = db
                .execute(
                    "UPDATE operating_costs.splits SET scanning = false, scan_note = $2
                     WHERE id = $1",
                    &[&id, &note],
                )
                .await
        {
            eprintln!("Bescheid {id}: {error:#}");
        }
        running().remove(&id);
    });
    Ok(())
}

/// Nach einem Neustart: unterbrochene Erkennungen noch einmal
pub fn resume(state: Shared) {
    tokio::spawn(async move {
        let ids: Vec<i32> = match state.db().await {
            Ok(db) => db
                .query(
                    "SELECT id FROM operating_costs.splits WHERE scanning ORDER BY id",
                    &[],
                )
                .await
                .map(|rows| rows.iter().map(|row| row.get(0)).collect())
                .unwrap_or_default(),
            Err(_) => return,
        };
        for id in ids {
            let _ = start(&state, id).await;
        }
    });
}

async fn read_file(state: &Shared, id: i32) -> Result<String, AppError> {
    let db = state.db().await?;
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
    let scanned = match scan::read(bytes, bescheid::badness, report).await {
        Ok(scanned) => scanned,
        Err(message) => {
            return Ok(format!(
                "Kein Text erkannt: {message} Bitte die Komponenten eintragen."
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
    let reading = bescheid::read(&scanned.rows);
    let db = &**state.db().await?;
    let (property_id, split) = model::split(db, id).await?;
    let positions = model::positions(db, property_id).await?;
    let splits = model::splits(db, property_id).await?;
    let group = positions
        .iter()
        .find(|p| p.id == split.position_id)
        .ok_or(AppError::NotFound)?;
    let draft = propose(&reading, group, &positions, &splits);
    db.execute(
        "UPDATE operating_costs.splits SET
             title = CASE WHEN $2 = '' THEN title ELSE $2 END,
             valid_from = coalesce($3::text::date, valid_from),
             valid_to = coalesce($4::text::date, valid_to),
             total = coalesce(round($5::bigint / 100.0, 2), total),
             recognized = $6, preview = $7, draft = $8
         WHERE id = $1",
        &[
            &id,
            &reading.title,
            &reading.from.map(Date::iso),
            &reading.to.map(Date::iso),
            &reading.total,
            &scanned.rows.join("\n"),
            &preview,
            &serde_json::to_value(&draft)?,
        ],
    )
    .await?;
    let source = if scanned.source == "pdf" {
        "Aus dem Text der PDF"
    } else {
        "Texterkennung"
    };
    Ok(match (draft.len(), reading.total) {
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
    shares: Vec<(String, i64, String)>,
}

fn validate(inputs: &Inputs) -> Result<Valid, Vec<String>> {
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
    let total = formula::evaluate(&inputs.total).unwrap_or_else(|e| {
        errors.push(format!("Gesamtbetrag: {e}"));
        None
    });
    let mut shares = Vec::new();
    for (index, row) in inputs.rows.iter().enumerate() {
        let place = if row.label.is_empty() {
            format!("Zeile {}", index + 1)
        } else {
            row.label.clone()
        };
        match formula::evaluate(&row.amount) {
            Ok(Some(amount)) if amount >= 0 => {
                shares.push((row.label.clone(), amount, row.target.clone()));
            }
            Ok(Some(_)) => errors.push(format!("{place}: Der Betrag darf nicht negativ sein.")),
            Ok(None) => errors.push(format!(
                "{place}: Der Betrag fehlt. Zum Entfernen bitte auch die Bezeichnung leeren."
            )),
            Err(message) => errors.push(format!("{place}: {message}")),
        }
    }
    if shares.iter().all(|(_, amount, _)| *amount == 0) {
        errors.push("Bitte mindestens eine Komponente mit Betrag eintragen.".into());
    }
    match (errors.is_empty(), from) {
        (true, Some(from)) => Ok(Valid {
            title: inputs.title.chars().take(200).collect(),
            from,
            to,
            total,
            shares,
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
    let inputs = Inputs::from_fields(&fields);
    if field(&fields, "aktion") == "pruefen" {
        return page_for(
            &**db,
            id,
            Some(inputs),
            "Neu gerechnet, noch nicht gespeichert.".into(),
            Vec::new(),
        )
        .await;
    }
    let valid = match validate(&inputs) {
        Ok(valid) => valid,
        Err(errors) => return page_for(&**db, id, Some(inputs), String::new(), errors).await,
    };
    let tx = db.transaction().await?;
    let mut positions = model::positions(&*tx, property_id).await?;
    let Some(group) = positions
        .iter()
        .find(|p| p.id == split.position_id)
        .cloned()
    else {
        return Err(AppError::NotFound);
    };
    let mut errors = Vec::new();
    if group.parent_id.is_some() {
        errors.push(format!(
            "{} ist selbst Unterposition und kann nicht aufgeteilt werden.",
            group.name
        ));
    }
    let mut created = Vec::new();
    let mut joined = Vec::new();
    let mut shares: Vec<(String, i64, Option<i32>)> = Vec::new();
    for (label, amount, target) in &valid.shares {
        let position_id = if target.is_empty() {
            None
        } else if let Some(name) = target.strip_prefix("neu:") {
            let name = name.trim();
            match positions.iter().find(|p| p.name == name) {
                Some(existing) => Some(existing.id),
                None => {
                    let topic = bescheid::topic_of(name);
                    // hinter die vorhandenen Unterpositionen, in der Reihenfolge des Bescheids
                    let sort = positions
                        .iter()
                        .filter(|p| p.parent_id == Some(group.id))
                        .map(|p| p.sort)
                        .fold(group.sort, i32::max)
                        + 1;
                    let id: i32 = tx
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
                    });
                    created.push(name.to_owned());
                    Some(id)
                }
            }
        } else {
            target.strip_prefix('p').and_then(|id| id.parse().ok())
        };
        if let Some(position_id) = position_id {
            let Some(position) = positions.iter().find(|p| p.id == position_id).cloned() else {
                errors.push(format!("{label}: Die Kostenposition gibt es nicht mehr."));
                continue;
            };
            if !can_join(&positions, &group, &position) {
                errors.push(format!(
                    "{label}: {} kann nicht Unterposition von {} sein: sie ist es schon bei \
                     einer anderen Position, hat selbst Unterpositionen oder ist die \
                     Sammelposition.",
                    position.name, group.name
                ));
                continue;
            }
            if position.parent_id.is_none() {
                tx.execute(
                    "UPDATE operating_costs.positions SET parent_id = $2 WHERE id = $1",
                    &[&position.id, &group.id],
                )
                .await?;
                if let Some(p) = positions.iter_mut().find(|p| p.id == position.id) {
                    p.parent_id = Some(group.id);
                }
                if !created.contains(&position.name) {
                    joined.push(position.name.clone());
                }
            }
        }
        shares.push((label.clone(), *amount, position_id));
    }
    if !errors.is_empty() {
        drop(tx);
        return page_for(&**db, id, Some(inputs), String::new(), errors).await;
    }
    tx.execute(
        "UPDATE operating_costs.splits SET title = $2, valid_from = $3::text::date,
             valid_to = $4::text::date, total = round($5::bigint / 100.0, 2), draft = NULL
         WHERE id = $1",
        &[
            &id,
            &valid.title,
            &valid.from.iso(),
            &valid.to.map(Date::iso),
            &valid.total,
        ],
    )
    .await?;
    tx.execute(
        "DELETE FROM operating_costs.split_shares WHERE split_id = $1",
        &[&id],
    )
    .await?;
    for (sort, (label, amount, position_id)) in (0i16..).zip(&shares) {
        tx.execute(
            "INSERT INTO operating_costs.split_shares (split_id, sort, label, amount, position_id)
             VALUES ($1, $2, $3, round($4::bigint / 100.0, 2), $5)",
            &[&id, &sort, label, amount, position_id],
        )
        .await?;
    }
    tx.commit().await?;
    let sum: i64 = shares.iter().map(|(_, amount, _)| amount).sum();
    let mut notice = format!(
        "Bescheid gespeichert: {} Komponenten, zusammen {}.",
        shares.len(),
        euro(sum)
    );
    if !created.is_empty() {
        notice.push_str(&format!(
            " Neue Unterpositionen: {} (nach Wohnfläche, bitte Schlüssel prüfen).",
            created.join(", ")
        ));
    }
    if !joined.is_empty() {
        notice.push_str(&format!(" Jetzt Unterposition: {}.", joined.join(", ")));
    }
    Ok(redirect_with(
        &format!("{BASE}/positionen/{}", group.id),
        &notice,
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
    let kind = name
        .rsplit_once('.')
        .and_then(|(_, extension)| Kind::from_extension(extension))
        .unwrap_or(Kind::Pdf);
    let download: String = split
        .file_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_. ".contains(*c))
        .collect();
    let download = if download.trim().is_empty() || preview {
        name.rsplit('/').next().unwrap_or("bescheid").to_owned()
    } else {
        download
    };
    Ok((
        [
            (header::CONTENT_TYPE, kind.content_type().to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{download}\""),
            ),
            // Der PDF-Viewer des Browsers braucht mehr als die strenge Vorgabe der Seiten
            (
                header::CONTENT_SECURITY_POLICY,
                "frame-ancestors 'none'".to_owned(),
            ),
        ],
        content,
    )
        .into_response())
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
        let previous = ShareRow {
            label: "S2 Straßenreinig. & Winterdienst".into(),
            amount: 1_907,
            position_id: None,
        };
        let suggest = |label: &str| suggest(label, group, &positions, &[&previous]);
        // Unterposition derselben Art
        assert_eq!(suggest("Grundsteuer B"), "p2");
        // Freie Position derselben Art wird Unterposition
        assert_eq!(suggest("Niederschlagswasser (qm)"), "p3");
        // Neue Unterposition mit dem Namen der Art
        assert_eq!(suggest("60-Liter-Behälter"), "neu:Abfallgebühren");
        // Wie im letzten Bescheid, auch "nicht umlegen"
        assert_eq!(suggest("S2 Straßenreinig. & Winterdienst"), "");
        // Unbekannt: nicht umlegen
        assert_eq!(suggest("Säumniszuschlag"), "");
    }
}
