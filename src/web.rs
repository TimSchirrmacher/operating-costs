//! Gemeinsamer Rahmen aller Oberflächen: Anmeldung, Schutz vor fremden Formularen,
//! Sicherheits-Header, Datenbank-Pool und Fehlerseiten.

use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use askama::Template;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
};
use deadpool_postgres::{Manager, ManagerConfig, Object, Pool, RecyclingMethod};
use tokio::signal::unix::{SignalKind, signal};
use tokio_postgres::NoTls;

use crate::{builder::Builder, config::Config, session, store::Store, tex::Templates};

const SECURITY_HEADERS: [(HeaderName, &str); 4] = [
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
         connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::REFERRER_POLICY, "same-origin"),
    (header::X_FRAME_OPTIONS, "DENY"),
];

pub struct AppState {
    pub pool: Pool,
    session_secret: Vec<u8>,
    pub files: Store,
    pub templates: Templates,
    pub builder: Builder,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(config: &Config) -> Result<Shared> {
        let manager = Manager::from_config(
            config.db.clone(),
            NoTls,
            ManagerConfig {
                recycling_method: RecyclingMethod::Fast,
            },
        );
        let pool = Pool::builder(manager).max_size(8).build()?;
        Ok(Arc::new(Self {
            pool,
            session_secret: config.session_secret.clone(),
            files: Store::new(config.data_dir.clone()),
            templates: Templates::new(config.data_dir.join("vorlagen")),
            builder: Builder::new(&config.builder_url)?,
        }))
    }

    pub async fn db(&self) -> Result<Object, AppError> {
        Ok(self
            .pool
            .get()
            .await
            .context("Datenbank nicht erreichbar")?)
    }
}

pub enum AppError {
    NotFound,
    /// Daten anderer Services sind (noch) nicht lesbar
    Unavailable(String),
    Internal(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(error: E) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "Diese Seite gibt es nicht.".to_owned(),
            ),
            Self::Unavailable(message) => (StatusCode::SERVICE_UNAVAILABLE, escape(&message)),
            Self::Internal(error) => {
                eprintln!("Fehler: {error:#}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Interner Fehler. Die Ursache steht im Log des Containers.".to_owned(),
                )
            }
        };
        let page = format!(
            "<!DOCTYPE html><html lang=\"de\"><meta charset=\"utf-8\"><title>Fehler</title>\
             <p>{message}</p><p><a href=\"/nebenkosten/\">Zur Übersicht</a></p></html>"
        );
        (status, Html(page)).into_response()
    }
}

pub type PageResult = Result<Response, AppError>;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render(template: &impl Template) -> PageResult {
    Ok(Html(template.render()?).into_response())
}

async fn guard(State(state): State<Shared>, request: Request, next: Next) -> Response {
    let is_public = is_public(request.uri().path());
    if !is_public && !session::is_valid(&state.session_secret, request.headers()) {
        return login_redirect(&request);
    }
    let is_read = matches!(*request.method(), Method::GET | Method::HEAD);
    if !is_read && !is_same_origin(request.headers()) {
        return (StatusCode::FORBIDDEN, "Anfrage von fremder Seite abgelehnt").into_response();
    }

    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    // Eine Antwort kann eigene Werte setzen, z. B. das PDF für den Viewer des Browsers
    for (name, value) in SECURITY_HEADERS {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    }
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Healthcheck und CSS gehen ohne Anmeldung.
fn is_public(path: &str) -> bool {
    path == "/nebenkosten/health"
        || path
            .strip_prefix("/nebenkosten/static/")
            .is_some_and(|file| !file.is_empty() && !file.contains('/'))
}

/// Ohne gültige Sitzung geht es zur Anmeldung und danach zurück auf dieselbe Seite.
/// htmx lädt nur Teile der Seite und braucht die Weiterleitung als Header.
fn login_redirect(request: &Request) -> Response {
    let headers = request.headers();
    let header_path = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(path_of_url)
    };
    let is_htmx = headers.contains_key("hx-request");
    let target = if is_htmx {
        header_path("hx-current-url")
    } else if matches!(*request.method(), Method::GET | Method::HEAD) {
        request.uri().path_and_query().map(|path| path.as_str())
    } else {
        header_path("referer")
    };
    let location = format!(
        "/auth/anmelden?zurueck={}",
        session::encode(target.unwrap_or("/"))
    );
    if is_htmx {
        return (StatusCode::UNAUTHORIZED, [("hx-redirect", location)]).into_response();
    }
    (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response()
}

/// "https://host/pfad?x=1" → "/pfad?x=1"
fn path_of_url(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    Some(rest.find('/').map_or("/", |start| &rest[start..]))
}

/// Das Sitzungs-Cookie (SameSite=Lax) schickt der Browser auch bei Formularen anderer
/// Websites unter vmtim.uk mit. Schreibende Anfragen müssen deshalb von dieser Website
/// selbst kommen.
fn is_same_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let origin_host = origin
        .to_str()
        .ok()
        .and_then(|origin| origin.split_once("://"))
        .map(|(_, host)| host);
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    origin_host.is_some() && origin_host == host
}

pub async fn health(State(state): State<Shared>) -> StatusCode {
    match state.pool.get().await {
        Ok(db) if db.simple_query("SELECT 1").await.is_ok() => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Prüfsumme des Stylesheets für seine Adresse (`app.css?v=...`). Nach einem Update lädt der
/// Browser so die neue Datei, statt bis zu einer Stunde die alte aus dem Cache zu nehmen.
pub const CSS_VERSION: u64 = fnv1a(include_bytes!("../static/app.css"));
/// Prüfsumme der Datums- und Monatsauswahl (`datum.js?v=...`)
pub const DATUM_VERSION: u64 = fnv1a(include_bytes!("../static/datum.js"));

const fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

pub async fn css() -> Response {
    static_file("text/css; charset=utf-8", include_str!("../static/app.css"))
}

/// Deutsche Auswahl für Datum und Monat, unabhängig von der Sprache des Browsers
pub async fn datum() -> Response {
    static_file(
        "text/javascript; charset=utf-8",
        include_str!("../static/datum.js"),
    )
}

/// Symbol im Browser-Tab: ein Haus
pub async fn favicon() -> Response {
    static_file("image/svg+xml", include_str!("../static/favicon.svg"))
}

fn static_file(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "private, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

pub async fn serve(port: u16, router: Router<Shared>, state: Shared) -> Result<()> {
    let app = router
        .fallback(|| async { AppError::NotFound })
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
    eprintln!("Weboberfläche läuft auf Port {port}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let Ok(mut terminate) = signal(SignalKind::terminate()) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// Für den Healthcheck im Container: das Image hat kein curl.
pub fn health_check(path: &str) -> Result<()> {
    let port = crate::config::port()?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .context("Weboberfläche nicht erreichbar")?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(stream, "GET {path} HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut response = [0u8; 12];
    stream.read_exact(&mut response)?;
    if !response.ends_with(b" 200") {
        bail!(
            "Healthcheck fehlgeschlagen: {}",
            String::from_utf8_lossy(&response)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_paths() {
        assert!(is_public("/nebenkosten/health"));
        assert!(is_public("/nebenkosten/static/app.css"));
        assert!(!is_public("/nebenkosten/"));
        assert!(!is_public("/nebenkosten/health/1"));
        assert!(!is_public("/nebenkosten/static/../1"));
        assert!(!is_public("/objekte/health"));
    }

    #[test]
    fn extracts_paths() {
        assert_eq!(path_of_url("https://h/a/b?c=1"), Some("/a/b?c=1"));
        assert_eq!(path_of_url("https://h"), Some("/"));
        assert_eq!(path_of_url("kaputt"), None);
    }
}
