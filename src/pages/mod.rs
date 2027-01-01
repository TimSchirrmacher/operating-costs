//! Seiten unter /nebenkosten/: Übersicht, Einrichtung eines Objekts (Kostenpositionen und
//! Zähler), Ablesungen, Belege, Abrechnungen, Schreiben und Vorlagen.

mod bundle;
mod costs;
mod letters;
mod mapping;
mod overview;
mod readings;
mod setup;
mod shares;
mod splits;
mod statements;
mod templates;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware::from_fn_with_state,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use common::documents::FILE_LIMIT;
use serde::Deserialize;

use crate::{
    date::Date,
    exchange::{UPLOAD_LIMIT, iso_date},
    parts,
    session::encode,
    web::Shared,
};

pub const BASE: &str = "/nebenkosten";
/// Größte eigene Vorlage
const TEMPLATE_LIMIT: usize = 256 * 1024;

pub use splits::resume as resume_scans;

/// Rechnet veraltete Schätzungen neu. Ein Fehler hält den Service nicht auf.
pub async fn refresh_estimates(state: &Shared) {
    if let Err(error) = shares::refresh(state).await {
        eprintln!("Aufteilungen nicht neu gerechnet: {error}");
    }
}

pub fn router(state: Shared) -> Router<Shared> {
    let upload = || DefaultBodyLimit::max(UPLOAD_LIMIT + 64 * 1024);
    Router::new()
        .route(
            "/nebenkosten",
            get(|| async { Redirect::to("/nebenkosten/") }),
        )
        .route("/nebenkosten/", get(overview::page))
        .route("/nebenkosten/objekte/{id}", get(setup::page))
        .route(
            "/nebenkosten/objekte/{id}/positionen",
            post(setup::create_position),
        )
        .route(
            "/nebenkosten/objekte/{id}/positionen/vorschlag",
            post(setup::suggest_positions),
        )
        .route("/nebenkosten/objekte/{id}/co2", post(setup::save_co2))
        .route(
            "/nebenkosten/objekte/{id}/kategorien",
            get(mapping::page).post(mapping::save),
        )
        .route(
            "/nebenkosten/positionen/{id}",
            get(setup::position_page).post(setup::save_position),
        )
        .route(
            "/nebenkosten/positionen/{id}/loeschen",
            post(setup::delete_position),
        )
        .route(
            "/nebenkosten/positionen/{id}/bescheide",
            post(splits::upload).layer(DefaultBodyLimit::max(FILE_LIMIT + 64 * 1024)),
        )
        .route(
            "/nebenkosten/positionen/{id}/bescheide/neu",
            post(splits::create),
        )
        .route(
            "/nebenkosten/bescheide/{id}",
            get(splits::page).post(splits::save),
        )
        .route("/nebenkosten/bescheide/{id}/zuordnung", post(splits::map))
        .route("/nebenkosten/bescheide/{id}/stand", get(splits::progress))
        .route("/nebenkosten/bescheide/{id}/erkennen", post(splits::rescan))
        .route("/nebenkosten/bescheide/{id}/loeschen", post(splits::delete))
        .route("/nebenkosten/bescheide/{id}/datei", get(splits::file))
        .route("/nebenkosten/bescheide/{id}/vorschau", get(splits::preview))
        .route(
            "/nebenkosten/objekte/{id}/zaehler",
            post(setup::create_meter),
        )
        .route(
            "/nebenkosten/zaehler/{id}",
            get(setup::meter_page).post(setup::save_meter),
        )
        .route(
            "/nebenkosten/zaehler/{id}/loeschen",
            post(setup::delete_meter),
        )
        .route(
            "/nebenkosten/objekte/{id}/ablesungen",
            get(readings::page).post(readings::save),
        )
        .route(
            "/nebenkosten/objekte/{id}/ablesungen/loeschen",
            post(readings::delete),
        )
        .route(
            "/nebenkosten/objekte/{id}/ablesungen/export",
            get(readings::export),
        )
        .route(
            "/nebenkosten/objekte/{id}/ablesungen/import",
            post(readings::import).layer(upload()),
        )
        .route("/nebenkosten/objekte/{id}/kosten", get(costs::page))
        .route(
            "/nebenkosten/objekte/{id}/kosten/neu",
            get(costs::new_form).post(costs::create),
        )
        .route(
            "/nebenkosten/objekte/{id}/kosten/alle-uebernehmen",
            post(costs::take_all),
        )
        .route(
            "/nebenkosten/objekte/{id}/kosten/zeitraeume",
            post(costs::recompute),
        )
        .route(
            "/nebenkosten/objekte/{id}/kosten/export",
            get(costs::export),
        )
        .route(
            "/nebenkosten/objekte/{id}/kosten/import",
            post(costs::import).layer(upload()),
        )
        .route(
            "/nebenkosten/kosten/{id}",
            get(costs::edit_form).post(costs::update),
        )
        .route("/nebenkosten/kosten/{id}/aufteilung", post(shares::save))
        .route("/nebenkosten/kosten/{id}/loeschen", post(costs::delete))
        .route("/nebenkosten/umsaetze/{id}/ignorieren", post(costs::ignore))
        .route(
            "/nebenkosten/umsaetze/{id}/vorschlagen",
            post(costs::unignore),
        )
        .route(
            "/nebenkosten/abrechnungen/neu",
            get(statements::new_form).post(statements::create),
        )
        .route(
            "/nebenkosten/objekte/{id}/abrechnung-import",
            post(bundle::import).layer(upload()),
        )
        .route("/nebenkosten/abrechnungen/{id}/datei", get(bundle::export))
        .route(
            "/nebenkosten/abrechnungen/{id}/mietzeiten",
            post(statements::save_tenancy),
        )
        .route(
            "/nebenkosten/mietzeiten/{id}/loeschen",
            post(statements::delete_tenancy),
        )
        .route("/nebenkosten/abrechnungen/{id}", get(statements::page))
        .route(
            "/nebenkosten/abrechnungen/{id}/einstellungen",
            get(statements::edit_form).post(statements::update),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/einzelbetraege",
            post(statements::save_direct),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/co2",
            post(statements::save_co2),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/bescheinigung",
            post(statements::save_certificate),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/erzeugen",
            post(statements::generate_all),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/hinterlegen",
            post(statements::take_over),
        )
        .route("/nebenkosten/abrechnungen/{id}/pdf", get(statements::pdf))
        .route(
            "/nebenkosten/abrechnungen/{id}/export",
            get(statements::export),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/loeschen",
            post(statements::delete),
        )
        .route(
            "/nebenkosten/schreiben/{id}",
            get(letters::page).post(letters::save),
        )
        .route("/nebenkosten/schreiben/{id}/pdf", get(letters::pdf))
        .route("/nebenkosten/schreiben/{id}/tex", get(letters::tex))
        .route(
            "/nebenkosten/schreiben/{id}/hinterlegen",
            post(letters::record),
        )
        .route(
            "/nebenkosten/schreiben/{id}/mail",
            post(letters::draft_mail),
        )
        .route(
            "/nebenkosten/schreiben/{id}/verschickt",
            post(letters::mark_posted),
        )
        .route(
            "/nebenkosten/schreiben/{id}/zahlung",
            post(letters::save_payment),
        )
        .route(
            "/nebenkosten/abrechnungen/{id}/verschickt",
            post(statements::mark_posted),
        )
        .route(
            "/nebenkosten/schreiben/{id}/versand",
            get(letters::mail_status),
        )
        .route("/nebenkosten/vorlagen", get(templates::page))
        .route(
            "/nebenkosten/vorlagen/{name}",
            get(templates::download)
                .post(templates::upload)
                .layer(DefaultBodyLimit::max(TEMPLATE_LIMIT + 16 * 1024)),
        )
        .route(
            "/nebenkosten/vorlagen/{name}/zuruecksetzen",
            post(templates::reset),
        )
        .layer(from_fn_with_state(state, parts::publish_changes))
}

pub fn redirect_with(path: &str, notice: &str) -> Response {
    let separator = if path.contains('?') { '&' } else { '?' };
    Redirect::to(&format!("{path}{separator}hinweis={}", encode(notice))).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct NoticeQuery {
    pub hinweis: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ConfirmForm {
    pub bestaetigt: String,
}

/// Formularfelder in ihrer Reihenfolge, für Formulare mit Feldern je Zeile
pub type Fields = Vec<(String, String)>;

pub fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map_or("", |(_, value)| value.as_str())
}

/// Datum aus "2026-05-31" (Datumsfeld) oder "31.05.2026"
pub fn parse_date(text: &str, label: &str) -> Result<Date, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{label} fehlt."));
    }
    Date::parse(&iso_date(text))
        .ok_or_else(|| format!("{label}: „{text}“ ist kein Datum (TT.MM.JJJJ)."))
}

pub fn optional_date(text: &str, label: &str) -> Result<Option<Date>, String> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        parse_date(text, label).map(Some)
    }
}

/// Formular „Verschickt am“: mit der Post oder persönlich übergeben
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct PostedForm {
    /// JJJJ-MM-TT, leer = doch nicht verschickt
    pub datum: String,
}

impl PostedForm {
    pub fn date(&self, today: Date) -> Result<Option<Date>, String> {
        match optional_date(&self.datum, "Verschickt am")? {
            Some(date) if date > today => {
                Err("Verschickt am: bitte ein Datum bis heute angeben.".into())
            }
            date => Ok(date),
        }
    }
}

/// Hundertstel ohne überflüssige Nullen, leer für keine Angabe
pub fn quantity(value: Option<i64>) -> String {
    value.map_or_else(String::new, crate::format::decimal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dates_from_forms() {
        assert_eq!(
            parse_date("31.05.2026", "Bis"),
            Ok(Date::parse("2026-05-31").unwrap())
        );
        assert_eq!(
            parse_date("2026-05-31", "Bis"),
            Ok(Date::parse("2026-05-31").unwrap())
        );
        assert!(parse_date("", "Bis").unwrap_err().contains("fehlt"));
        assert!(parse_date("31.02.2026", "Bis").is_err());
        assert_eq!(optional_date(" ", "x"), Ok(None));
    }
}
