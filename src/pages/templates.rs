//! Eigene LaTeX-Vorlagen: herunterladen, geprüft hochladen, zurücksetzen

use askama::Template;
use axum::{
    extract::{Multipart, Path, Query, State},
    http::header,
    response::IntoResponse,
};

use common::tone::Tone;

use super::{BASE, NoticeQuery, TEMPLATE_LIMIT, redirect_with};
use crate::{
    builder::BuildError,
    statement,
    tex::TEMPLATES,
    web::{AppError, PageResult, Shared, render},
};

pub struct TemplateRow {
    pub name: &'static str,
    pub description: &'static str,
    pub custom: bool,
}

#[derive(Template)]
#[template(path = "templates.html")]
struct Page {
    nav: &'static str,
    errors: Vec<String>,
    notice: String,
    templates: Vec<TemplateRow>,
    dir: String,
}

fn view(state: &Shared, errors: Vec<String>, notice: String) -> PageResult {
    render(&Page {
        nav: "nebenkosten",
        errors,
        notice,
        templates: TEMPLATES
            .iter()
            .map(|template| TemplateRow {
                name: template.name,
                description: template.description,
                custom: state.templates.is_custom(template.name),
            })
            .collect(),
        dir: state.templates.dir().display().to_string(),
    })
}

pub async fn page(State(state): State<Shared>, Query(query): Query<NoticeQuery>) -> PageResult {
    view(&state, Vec::new(), query.hinweis)
}

pub async fn download(State(state): State<Shared>, Path(name): Path<String>) -> PageResult {
    let source = state.templates.source(&name).ok_or(AppError::NotFound)?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/x-tex; charset=utf-8".to_owned(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        source,
    )
        .into_response())
}

/// Speichert eine eigene Vorlage, wenn die Beispielabrechnungen damit ein PDF ergeben
pub async fn upload(
    State(state): State<Shared>,
    Path(name): Path<String>,
    mut multipart: Multipart,
) -> PageResult {
    let path = state
        .templates
        .custom_path(&name)
        .ok_or(AppError::NotFound)?;
    let mut source = None;
    while let Some(field) = multipart.next_field().await? {
        if field.name() == Some("datei") {
            source = Some(field.bytes().await?);
        }
    }
    let error = |message: String| view(&state, vec![message], String::new());
    let Some(bytes) = source.filter(|bytes| !bytes.is_empty()) else {
        return error("Bitte eine Datei auswählen.".into());
    };
    if bytes.len() > TEMPLATE_LIMIT {
        return error(format!("{name}: Die Datei ist größer als 256 KB."));
    }
    let Ok(text) = String::from_utf8(bytes.to_vec()) else {
        return error(format!("{name}: Die Datei ist nicht in UTF-8 gespeichert."));
    };
    let text = text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .replace("\r\n", "\n");
    let context = statement::sample::document()
        .map_err(|message| anyhow::anyhow!("Beispieldaten ungültig: {message}"))?;
    let tex = match state
        .templates
        .render("rahmen.tex", &context, Some((&name, &text)))
    {
        Ok(tex) => tex,
        Err(message) => return error(format!("{name}: {message}")),
    };
    // Die persönliche Fassung nur auf Fehler in der Vorlage prüfen, das PDF der formellen
    for tone in [Tone::Single, Tone::Several] {
        let mut context = context.clone();
        for brief in context["briefe"].as_array_mut().into_iter().flatten() {
            brief["ansprache"] = tone.code().into();
        }
        let replaced = Some((name.as_str(), text.as_str()));
        if let Err(message) = state.templates.render("rahmen.tex", &context, replaced) {
            return error(format!("{name}: {message}"));
        }
    }
    match state.builder.build(&tex).await {
        Ok(_) => {}
        Err(BuildError::Latex(log)) => {
            return error(format!(
                "{name} ergibt mit den Beispielabrechnungen kein PDF:\n{log}"
            ));
        }
        Err(other) => return error(other.to_string()),
    }
    let partial = path.with_extension("tex.neu");
    tokio::fs::write(&partial, text.as_bytes()).await?;
    tokio::fs::rename(&partial, &path).await?;
    Ok(redirect_with(
        &format!("{BASE}/vorlagen"),
        &format!("{name} gespeichert. Neue Schreiben verwenden die eigene Vorlage."),
    ))
}

pub async fn reset(State(state): State<Shared>, Path(name): Path<String>) -> PageResult {
    let path = state
        .templates
        .custom_path(&name)
        .ok_or(AppError::NotFound)?;
    match tokio::fs::remove_file(&path).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(redirect_with(
        &format!("{BASE}/vorlagen"),
        &format!("{name}: wieder die mitgelieferte Vorlage."),
    ))
}
