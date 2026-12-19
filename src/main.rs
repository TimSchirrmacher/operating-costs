mod bescheid;
mod builder;
mod bundle;
mod calc;
mod config;
mod date;
mod exchange;
mod filters;
mod format;
mod formula;
mod mail;
mod migrate;
mod model;
mod pages;
mod period;
mod scan;
mod session;
mod split;
mod statement;
mod store;
mod tex;
mod web;

use std::process::ExitCode;

use anyhow::Result;

const USAGE: &str = "\
Verwendung: operating-costs <Befehl>
  run      Weboberfläche starten (Standard)
  health   Fehlercode 1, wenn die Oberfläche nicht antwortet";

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_transaction_parts.sql"),
    include_str!("../migrations/0003_tenancies.sql"),
    include_str!("../migrations/0004_position_categories.sql"),
    include_str!("../migrations/0005_position_billing.sql"),
    include_str!("../migrations/0006_position_groups.sql"),
    include_str!("../migrations/0007_mail.sql"),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] | ["run"] => run(),
        ["health"] => web::health_check("/nebenkosten/health"),
        _ => Err(anyhow::anyhow!("unbekannter Befehl\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Fehler: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let config = config::Config::load("operating-costs")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let state = web::AppState::new(&config)?;
        state.files.prepare().await?;
        migrate::migrate(&state.pool, "operating_costs", MIGRATIONS).await;
        mail::spawn(state.clone());
        web::serve(config.port, pages::router(), state).await
    })
}
