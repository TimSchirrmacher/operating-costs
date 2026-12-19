//! Ein Schreiben: Eingaben je Mietverhältnis, Vorschau des Ergebnisses, Erzeugen als PDF und
//! Eintragen der neuen Vorauszahlung in die Eingangskontrolle

use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::header,
    response::IntoResponse,
};
use serde::Deserialize;

use super::{BASE, Fields, NoticeQuery, field, quantity, redirect_with};
use crate::{
    calc::Key,
    filters,
    format::euro,
    model::{self, LetterInput, LetterRow},
    statement::{self, Adjustment, View},
    web::{AppError, PageResult, Shared, render},
};

pub struct LineRow {
    /// Überschrift einer Sammelposition
    pub header: bool,
    /// Unterposition einer Sammelposition
    pub sub: bool,
    pub name: String,
    pub key: String,
    pub total: String,
    pub quantity_total: String,
    pub quantity_share: String,
    pub share: String,
}

pub struct DirectInput {
    pub id: i32,
    pub name: String,
    pub value: String,
}

#[derive(Template)]
#[template(path = "letter.html")]
struct Page {
    nav: &'static str,
    notice: String,
    errors: Vec<String>,
    id: i32,
    statement_id: i32,
    contract_id: i32,
    property: String,
    period: String,
    tenant: String,
    unit: String,
    facts: Vec<(String, String)>,
    lines: Vec<LineRow>,
    cost: String,
    input: LetterInput,
    /// "de" oder "en"
    language: &'static str,
    direct: Vec<DirectInput>,
    schedule: String,
    suggestion: String,
    default_month: String,
    generated: String,
    stale: bool,
    can_record: bool,
    recorded: bool,
}

/// Seite eines Schreibens mit zusätzlichen Meldungen, z. B. vom Erzeugen
fn page_for(
    view: &View,
    letter: &LetterRow,
    notice: String,
    extra_errors: Vec<String>,
) -> PageResult {
    let tenant = view
        .contract(letter.contract_id)
        .map_or(letter.tenant.clone(), |c| c.tenant().to_owned());
    let part = view.outcome.part(letter.contract_id);
    let mut errors = extra_errors;
    for error in view.letter_errors(letter) {
        if !errors.contains(&error) {
            errors.push(error);
        }
    }
    let mut facts = Vec::new();
    let mut lines = Vec::new();
    let mut schedule = String::new();
    let mut suggestion = String::new();
    if let Some(part) = part {
        facts.push((
            "Mietzeit im Zeitraum".to_owned(),
            format!(
                "{} – {} ({} von {} Tagen)",
                part.from, part.to, part.days, view.outcome.days
            ),
        ));
        facts.push(("Kosten".to_owned(), euro(part.cost)));
        schedule = part
            .prepayments
            .parts
            .iter()
            .map(|(months, amount)| format!("{months} × {}", euro(*amount)))
            .collect::<Vec<_>>()
            .join(" + ");
        facts.push((
            "Vorauszahlungen".to_owned(),
            if part.prepayments.overridden {
                format!("{} (von Hand)", euro(part.prepayments.total))
            } else {
                format!("{} ({schedule})", euro(part.prepayments.total))
            },
        ));
        facts.push((
            "Ergebnis".to_owned(),
            match part.balance {
                b if b < 0 => format!("Nachzahlung {}", euro(-b)),
                b if b > 0 => format!("Guthaben {}", euro(b)),
                _ => "ausgeglichen".to_owned(),
            },
        ));
        for position in &view.positions {
            if view.groups.contains(&position.id) {
                let (mut cost, mut share) = (0, 0);
                for child in view.children(position.id) {
                    cost += view.outcome.total(child.id).map_or(0, |t| t.billed());
                    share += part.line(child.id).map_or(0, |l| l.share);
                }
                lines.push(LineRow {
                    header: true,
                    sub: false,
                    name: position.name.clone(),
                    key: "laut Bescheid aufgeteilt".into(),
                    total: euro(cost),
                    quantity_total: String::new(),
                    quantity_share: String::new(),
                    share: euro(share),
                });
                continue;
            }
            let (Some(total), Some(line)) =
                (view.outcome.total(position.id), part.line(position.id))
            else {
                continue;
            };
            let unit = position.quantity_unit();
            let amount = |value: Option<i64>| {
                value.map_or_else(String::new, |v| format!("{} {unit}", quantity(Some(v))))
            };
            lines.push(LineRow {
                header: false,
                sub: view.group_of(position).is_some(),
                name: position.name.clone(),
                key: position.key_text(),
                total: euro(total.billed()),
                quantity_total: amount(total.quantity),
                quantity_share: amount(line.quantity),
                share: euro(line.share),
            });
        }
        let settings = &view.statement.settings;
        let current = view
            .contract(letter.contract_id)
            .and_then(|c| {
                let month = view.adjustment_month(letter).ok()?;
                c.calc
                    .amount_at(month.add_months(-1))
                    .or_else(|| c.calc.amount_at(month))
            })
            .map(|a| a.prepayment);
        suggestion = match (
            current,
            crate::calc::suggestion(
                part,
                current.unwrap_or(0),
                settings.threshold(),
                settings.step(),
            ),
        ) {
            (Some(current), Some(new)) => format!(
                "Vorschlag: {} statt bisher {} im Monat.",
                euro(new),
                euro(current)
            ),
            (Some(current), None) => format!(
                "Kein Vorschlag: Die Nachzahlung liegt nicht über {}. Bisher {} im Monat.",
                euro(settings.threshold()),
                euro(current)
            ),
            (None, _) => "Für den Monat der Anpassung gibt es keine Sollmiete.".to_owned(),
        };
    }
    if let Ok(Some(adjustment)) = view.adjustment(letter) {
        facts.push((
            "Neue Vorauszahlung".to_owned(),
            format!(
                "{} ab {} (bisher {})",
                euro(adjustment.new),
                adjustment.from.month_name(),
                euro(adjustment.old)
            ),
        ));
    }
    let stale = letter.context.as_ref().is_some_and(|context| {
        view.letter_errors(letter).is_empty()
            && view.brief(letter).ok().as_ref() != context.get("brief")
    });
    render(&Page {
        nav: "nebenkosten",
        notice,
        errors,
        id: letter.id,
        statement_id: view.statement.id,
        contract_id: letter.contract_id,
        property: view.property.name.clone(),
        period: view.statement.period(),
        unit: part.map(|p| view.unit_name(p.unit_id)).unwrap_or_default(),
        tenant,
        facts,
        cost: part.map(|p| euro(p.cost)).unwrap_or_default(),
        lines,
        direct: view
            .positions
            .iter()
            .filter(|p| p.key == Key::Direct)
            .map(|p| DirectInput {
                id: p.id,
                name: p.name.clone(),
                value: letter
                    .inputs
                    .direkt
                    .get(&p.id.to_string())
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect(),
        input: letter.inputs.clone(),
        language: view.language(letter),
        schedule,
        suggestion,
        default_month: view
            .statement
            .letter_date
            .first_of_month()
            .add_months(1)
            .short_month(),
        generated: letter.generated.clone().unwrap_or_default(),
        stale,
        can_record: letter.generated.is_some()
            && letter.new_prepayment.is_some()
            && letter.new_from.is_some()
            && !letter.recorded,
        recorded: letter.recorded,
    })
}

async fn load(
    db: &impl tokio_postgres::GenericClient,
    id: i32,
) -> Result<(View, LetterRow), AppError> {
    let letter = model::letter(db, id).await?;
    let view = View::load(db, letter.statement_id).await?;
    let letter = view
        .letters
        .iter()
        .find(|l| l.id == id)
        .cloned()
        .ok_or(AppError::NotFound)?;
    Ok((view, letter))
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<NoticeQuery>,
) -> PageResult {
    let db = state.db().await?;
    let (view, letter) = load(&**db, id).await?;
    page_for(&view, &letter, query.hinweis, Vec::new())
}

fn inputs_from(fields: &Fields, view: &View, previous: &LetterInput) -> LetterInput {
    let text = |name: &str| field(fields, name).trim().to_owned();
    let mut direkt = previous.direkt.clone();
    for position in view.positions.iter().filter(|p| p.key == Key::Direct) {
        let value = text(&format!("direkt_{}", position.id));
        if value.is_empty() {
            direkt.remove(&position.id.to_string());
        } else {
            direkt.insert(position.id.to_string(), value);
        }
    }
    let anpassung = match text("anpassung").as_str() {
        "nein" => "nein",
        "betrag" => "betrag",
        _ => "auto",
    };
    LetterInput {
        empfaenger: field(fields, "empfaenger").trim().replace("\r\n", "\n"),
        anrede: text("anrede"),
        direkt,
        vorauszahlungen: text("vorauszahlungen"),
        vorauszahlungen_text: text("vorauszahlungen_text"),
        anpassung: anpassung.into(),
        neue_vorauszahlung: text("neue_vorauszahlung"),
        // Wie bisher als JJJJ-MM speichern, das Feld zeigt MM/JJJJ
        neue_ab: crate::date::Date::parse_month(&text("neue_ab"))
            .map_or_else(|| text("neue_ab"), crate::date::Date::iso_month),
        hinterlegen: if text("hinterlegen") == "ja" {
            "ja".into()
        } else {
            String::new()
        },
        zusatz: field(fields, "zusatz").trim().replace("\r\n", "\n"),
        sprache: match text("sprache").as_str() {
            "en" => "en".into(),
            "de" => "de".into(),
            _ => previous.sprache.clone(),
        },
    }
}

/// Speichert die Eingaben, mit `aktion=erzeugen` entsteht danach gleich das PDF
pub async fn save(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let (view, letter) = load(&**db, id).await?;
    let inputs = inputs_from(&fields, &view, &letter.inputs);
    db.execute(
        "UPDATE operating_costs.letters SET inputs = $2 WHERE id = $1",
        &[&id, &serde_json::to_value(&inputs)?],
    )
    .await?;
    if field(&fields, "aktion") != "erzeugen" {
        return Ok(redirect_with(
            &format!("{BASE}/schreiben/{id}"),
            "Eingaben gespeichert.",
        ));
    }
    let (view, letter) = load(&**db, id).await?;
    match statement::generate(&state, &mut db, &view, &letter).await? {
        Ok(notice) => Ok(redirect_with(&format!("{BASE}/schreiben/{id}"), &notice)),
        Err(errors) => {
            let (view, letter) = load(&**db, id).await?;
            let mut shown = vec!["Nicht erzeugt.".to_owned()];
            shown.extend(errors);
            page_for(&view, &letter, String::new(), shown)
        }
    }
}

#[derive(Deserialize, Default)]
pub struct FileQuery {
    pub download: Option<String>,
}

async fn file_response(
    state: &Shared,
    id: i32,
    extension: &str,
    content_type: &'static str,
    download: bool,
) -> PageResult {
    let db = state.db().await?;
    let letter = model::letter(&**db, id).await?;
    if letter.file.is_empty() {
        return Err(AppError::NotFound);
    }
    let content = state
        .files
        .read(&letter.file, extension)
        .await?
        .ok_or(AppError::NotFound)?;
    let name = letter.file.rsplit('/').next().unwrap_or("abrechnung");
    let disposition = format!(
        "{}; filename=\"{name}.{extension}\"",
        if download { "attachment" } else { "inline" }
    );
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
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

pub async fn pdf(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<FileQuery>,
) -> PageResult {
    file_response(
        &state,
        id,
        "pdf",
        "application/pdf",
        query.download.is_some(),
    )
    .await
}

pub async fn tex(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    file_response(&state, id, "tex", "text/plain; charset=utf-8", true).await
}

/// Trägt die neue Vorauszahlung aus dem erzeugten Schreiben in die Eingangskontrolle ein
pub async fn record(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let mut db = state.db().await?;
    let (view, letter) = load(&**db, id).await?;
    let (Some(new), Some(from)) = (letter.new_prepayment, letter.new_from) else {
        return page_for(
            &view,
            &letter,
            String::new(),
            vec!["Das erzeugte Schreiben enthält keine neue Vorauszahlung.".into()],
        );
    };
    let old = view
        .contract(letter.contract_id)
        .and_then(|c| {
            c.calc
                .amount_at(from.add_months(-1))
                .or_else(|| c.calc.amount_at(from))
        })
        .map_or(0, |a| a.prepayment);
    let adjustment = Adjustment {
        old,
        new,
        from,
        suggested: false,
    };
    let tx = db.transaction().await?;
    match statement::record(&*tx, letter.id, letter.contract_id, &adjustment).await? {
        Ok(text) => {
            tx.commit().await?;
            Ok(redirect_with(&format!("{BASE}/schreiben/{id}"), &text))
        }
        Err(message) => {
            drop(tx);
            page_for(&view, &letter, String::new(), vec![message])
        }
    }
}
