use std::{env, time::Duration};

use anyhow::{Context, Result, ensure};

pub struct Config {
    pub db: tokio_postgres::Config,
    pub port: u16,
    /// Schlüssel für das Sitzungs-Cookie, derselbe wie im Service auth
    pub session_secret: Vec<u8>,
    /// Volume für Schreiben und eigene Vorlagen
    pub data_dir: std::path::PathBuf,
    /// Adresse des Service latex-builder
    pub builder_url: String,
}

impl Config {
    pub fn load(service: &str) -> Result<Self> {
        let mut db = tokio_postgres::Config::new();
        db.host(var("DB_HOST", "postgres"))
            .port(parse("DB_PORT", "5432")?)
            .dbname(var("DB_NAME", "immobilien"))
            .user(var("DB_USER", &service.replace('-', "_")))
            .password(required("DB_PASSWORD")?)
            .application_name(service)
            .connect_timeout(Duration::from_secs(5));

        let session_secret = required("SESSION_SECRET")?;
        ensure!(
            session_secret.chars().count() >= 32,
            "SESSION_SECRET muss mindestens 32 Zeichen lang sein"
        );
        Ok(Self {
            db,
            port: port()?,
            session_secret: session_secret.into_bytes(),
            data_dir: var("DATA_DIR", "/data").into(),
            builder_url: var("LATEX_BUILDER_URL", "http://latex-builder:8080"),
        })
    }
}

pub fn port() -> Result<u16> {
    parse("PORT", "8080")
}

fn var(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn parse<T>(name: &str, default: &str) -> Result<T>
where
    T: std::str::FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    var(name, default)
        .parse()
        .with_context(|| format!("{name} ist ungültig"))
}

fn required(name: &str) -> Result<String> {
    let value = var(name, "").trim().to_owned();
    ensure!(!value.is_empty(), "Umgebungsvariable {name} fehlt");
    Ok(value)
}
