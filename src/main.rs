mod bescheid;
mod bundle;
mod calc;
mod co2;
mod compare;
mod due;
mod formula;
mod labor;
mod mail;
mod model;
mod pages;
mod parts;
mod payment;
mod period;
mod split;
mod statement;
mod table;
mod tex;
mod web;

#[cfg(test)]
mod tests;

use std::process::ExitCode;

use anyhow::Result;
use common::{builder, cli, config, date, exchange, filters, format, migrate, session, store};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_transaction_parts.sql"),
    include_str!("../migrations/0003_tenancies.sql"),
    include_str!("../migrations/0004_position_categories.sql"),
    include_str!("../migrations/0005_position_billing.sql"),
    include_str!("../migrations/0006_position_groups.sql"),
    include_str!("../migrations/0007_mail.sql"),
    include_str!("../migrations/0008_scan_state.sql"),
    include_str!("../migrations/0009_cost_splits.sql"),
    include_str!("../migrations/0010_cost_parts.sql"),
    include_str!("../migrations/0011_scan_attempts.sql"),
    include_str!("../migrations/0012_mail_returned.sql"),
    include_str!("../migrations/0013_due.sql"),
    include_str!("../migrations/0014_tax_co2_payments.sql"),
];

fn main() -> ExitCode {
    cli::server("operating-costs", "/nebenkosten/health", run)
}

async fn run() -> Result<()> {
    let config = config::LetterConfig::load("operating-costs")?;
    let state = web::AppState::new(&config)?;
    state.files.prepare().await?;
    migrate::migrate(&state.pool, "operating_costs", MIGRATIONS).await;
    pages::refresh_estimates(&state).await;
    parts::publish(&state).await;
    mail::spawn(state.clone());
    pages::resume_scans(state.clone());
    let shared = state.clone();
    common::due::spawn(move || due::refresh(shared.clone()));
    web::serve(&web::UI, config.port, pages::router(state.clone()), state).await
}
