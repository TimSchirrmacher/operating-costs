//! Versand der Abrechnungen per Mail über den Service mail, wie in rent-letters. operating-costs
//! legt die Nachricht mit dem PDF als Anhang in `mail.messages` an (Rolle `mail_client`, Verweis
//! `letter:<id>`), mail verschickt sie über SMTP. Der Stand kommt aus `mail.messages`, der letzte
//! Versand steht zusätzlich in `operating_costs.letters` (`mailed_at`, `mailed_to`).
//! Abgeglichen wird bei jeder Seite und jede Minute.

use std::collections::HashMap;

pub use common::mail::*;
use tokio_postgres::GenericClient;

use crate::{
    model::{Sender, is_missing_access, readable},
    web::{AppError, Shared},
};

/// Stand je Schreiben, siehe [`common::mail::summaries`]
pub async fn summaries(
    db: &impl GenericClient,
    letter: Option<i32>,
) -> Result<HashMap<i32, Summary>, AppError> {
    common::mail::summaries(db, "operating_costs", letter).await
}

/// Gleicht den Versand jede Minute ab
pub fn spawn(state: Shared) {
    common::mail::spawn(state, "operating_costs");
}

/// Angaben eines Schreibens für die Vorbelegung
pub struct Letter<'a> {
    pub greeting: &'a str,
    /// "de" oder "en"
    pub language: &'a str,
    /// „01.01.2025 – 31.12.2025“
    pub period: String,
    /// „WE 1, Musterhaus“
    pub unit: String,
}

/// Vorbelegung: Empfänger, Betreff und Begleittext
pub fn draft(letter: &Letter<'_>, sender: &Sender, to: &[String]) -> MailForm {
    let english = letter.language == "en";
    let greeting = letter.greeting.trim();
    let greeting = match (greeting.is_empty(), english) {
        (false, _) => greeting,
        (true, true) => "Dear Sir or Madam,",
        (true, false) => "Sehr geehrte Damen und Herren,",
    };
    let signature = if sender.signature.trim().is_empty() {
        sender.name.trim()
    } else {
        sender.signature.trim()
    };
    let plural = sender.plural;
    let unit = if letter.unit.is_empty() {
        String::new()
    } else {
        format!(" ({})", letter.unit)
    };
    let (subject, body) = if english {
        (
            format!("Operating cost statement {}", letter.period),
            format!(
                "{greeting}\n\nplease find attached {} operating cost statement for the period {}{unit} as a PDF.\n\nYours sincerely\n{signature}",
                if plural { "our" } else { "my" },
                letter.period
            ),
        )
    } else {
        (
            format!("Betriebskostenabrechnung {}", letter.period),
            format!(
                "{greeting}\n\nanbei erhalten Sie {} Betriebskostenabrechnung für den Zeitraum {}{unit} als PDF.\n\nMit freundlichen Grüßen\n{signature}",
                if plural { "unsere" } else { "meine" },
                letter.period
            ),
        )
    };
    MailForm {
        an: to.join(", "),
        betreff: subject,
        text: body,
    }
}

/// E-Mail-Adressen der Mieter eines Mietverhältnisses mit Namen: aus dem neuesten Mietvertrag
/// der Einheit in lease-contracts, wenn alle seine Nachnamen im Namen des Mietverhältnisses
/// vorkommen (wie die Anrede in rent-letters). Leer ohne Leserolle.
pub async fn tenant_emails(
    db: &impl GenericClient,
    contract: i32,
) -> Result<Vec<(String, String)>, AppError> {
    for table in ["leases", "lease_tenants", "tenants"] {
        if !readable(db, "lease_contracts", table).await? {
            return Ok(Vec::new());
        }
    }
    let row = match db
        .query_opt(
            "SELECT unit_id, tenant FROM rent_check.contracts WHERE id = $1",
            &[&contract],
        )
        .await
    {
        Ok(row) => row,
        Err(error) if is_missing_access(&error) => None,
        Err(error) => return Err(error.into()),
    };
    let Some((Some(unit), tenant)) =
        row.map(|row| (row.get::<_, Option<i32>>(0), row.get::<_, String>(1)))
    else {
        return Ok(Vec::new());
    };
    let rows = db
        .query(
            "SELECT l.id, t.first_name, t.last_name, t.email
             FROM lease_contracts.leases l
             JOIN lease_contracts.lease_tenants lt ON lt.lease_id = l.id
             JOIN lease_contracts.tenants t ON t.id = lt.tenant_id
             WHERE l.unit_id = $1
             ORDER BY l.created_at DESC, l.id DESC, lt.position",
            &[&unit],
        )
        .await?;
    // Je Mietvertrag: Vorname, Nachname, E-Mail-Adresse der Mieter
    type People = Vec<(String, String, String)>;
    let mut leases: Vec<(i32, People)> = Vec::new();
    for row in &rows {
        let id: i32 = row.get(0);
        let person = (row.get(1), row.get(2), row.get(3));
        match leases.iter_mut().find(|(lease, _)| *lease == id) {
            Some((_, people)) => people.push(person),
            None => leases.push((id, vec![person])),
        }
    }
    let tenant = tenant.to_lowercase();
    let people = leases
        .into_iter()
        .map(|(_, people)| people)
        .find(|people| {
            people
                .iter()
                .all(|(_, last, _)| tenant.contains(&last.to_lowercase()))
        })
        .unwrap_or_default();
    let mut list: Vec<(String, String)> = Vec::new();
    for (first, last, email) in people {
        let email = email.trim().to_owned();
        if !is_address(&email) {
            continue;
        }
        let name = format!("{first} {last}").trim().to_owned();
        match list
            .iter_mut()
            .find(|(a, _)| a.eq_ignore_ascii_case(&email))
        {
            Some((_, names)) => *names = format!("{names} und {name}"),
            None => list.push((email, name)),
        }
    }
    Ok(list)
}

/// Vorbelegte Empfänger: Mieter mit Adresse aus lease-contracts, sonst die Adressen des letzten
/// Versands an dieses Mietverhältnis hier oder in rent-letters
pub async fn default_recipients(
    db: &impl GenericClient,
    contract: i32,
) -> Result<Vec<String>, AppError> {
    let emails = tenant_emails(db, contract).await?;
    if !emails.is_empty() {
        return Ok(emails.into_iter().map(|(address, _)| address).collect());
    }
    let mut last: Option<String> = db
        .query_opt(
            "SELECT mailed_to FROM operating_costs.letters
             WHERE contract_id = $1 AND mailed_at IS NOT NULL
             ORDER BY mailed_at DESC LIMIT 1",
            &[&contract],
        )
        .await?
        .map(|row| row.get(0));
    if last.is_none() && readable(db, "rent_letters", "letters").await? {
        // Über to_jsonb, damit es auch vor rent-letters 0.22 geht
        last = match db
            .query_opt(
                "SELECT to_jsonb(l) ->> 'mailed_to' FROM rent_letters.letters l
                 WHERE contract_id = $1 AND to_jsonb(l) ->> 'mailed_at' IS NOT NULL
                 ORDER BY to_jsonb(l) ->> 'mailed_at' DESC LIMIT 1",
                &[&contract],
            )
            .await
        {
            Ok(row) => row.and_then(|row| row.get(0)),
            Err(error) if is_missing_access(&error) => None,
            Err(error) => return Err(error.into()),
        };
    }
    Ok(last
        .map(|to| to.split(", ").map(str::to_owned).collect())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_statement_mail() {
        let sender = Sender {
            name: "Tim Vermieter".into(),
            ..Sender::default()
        };
        let letter = Letter {
            greeting: "Sehr geehrte Frau Muster,",
            language: "de",
            period: "01.01.2025 – 31.12.2025".into(),
            unit: "WE 1, Musterhaus".into(),
        };
        let form = draft(&letter, &sender, &["a@example.org".into()]);
        assert_eq!(form.an, "a@example.org");
        assert_eq!(
            form.betreff,
            "Betriebskostenabrechnung 01.01.2025 – 31.12.2025"
        );
        assert!(
            form.text
                .starts_with("Sehr geehrte Frau Muster,\n\nanbei erhalten Sie meine")
        );
        assert!(
            form.text
                .ends_with("Mit freundlichen Grüßen\nTim Vermieter")
        );
    }
}
