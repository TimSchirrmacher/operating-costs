use std::time::Duration;

use anyhow::{Context, Result};
use deadpool_postgres::Pool;

/// Führt die Migrationen des eigenen Schemas aus. Wartet, bis die Datenbank bereit ist.
pub async fn migrate(pool: &Pool, schema: &str, migrations: &[&str]) {
    loop {
        match try_migrate(pool, schema, migrations).await {
            Ok(()) => return,
            Err(error) => {
                eprintln!("Warte auf Datenbank: {error:#}");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    }
}

async fn try_migrate(pool: &Pool, schema: &str, migrations: &[&str]) -> Result<()> {
    let mut db = pool.get().await?;
    db.batch_execute(&format!(
        "CREATE TABLE IF NOT EXISTS {schema}.schema_migrations (version integer PRIMARY KEY)"
    ))
    .await?;
    for (version, sql) in (1i32..).zip(migrations) {
        let tx = db.transaction().await?;
        let insert =
            format!("INSERT INTO {schema}.schema_migrations VALUES ($1) ON CONFLICT DO NOTHING");
        if tx.execute(&insert, &[&version]).await? == 1 {
            tx.batch_execute(sql)
                .await
                .with_context(|| format!("Migration {version} fehlgeschlagen"))?;
            tx.commit().await?;
        }
    }
    Ok(())
}
