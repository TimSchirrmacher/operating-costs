//! Abrechnungsfristen für die Aufgaben (tasks), in operating_costs.due: Die Abrechnung muss dem
//! Mieter spätestens zwölf Monate nach dem Ende des Zeitraums zugehen (§ 556 Abs. 3 BGB), danach
//! sind Nachzahlungen ausgeschlossen. Je Objekt und abgelaufenem Zeitraum eine Zeile, bis alle
//! Schreiben verschickt sind (per Mail oder als verschickt vermerkt), auch wenn es noch keine
//! Abrechnung gibt. Dann zählt der Standard-Zeitraum des Objekts, und nur, wenn ein Mieter in
//! dieser Zeit Vorauszahlungen leisten sollte.
//!
//! Fristen, die beim ersten Lauf schon verstrichen sind, kommen nicht dazu. Eine bekannte bleibt
//! auch danach stehen: Der Mieter kann die Abrechnung weiter verlangen.
//!
//! Bei einem verkauften Objekt bleiben die Zeiträume, die vor dem Verkauf zu Ende waren. Den
//! laufenden rechnet der Käufer ab (BGH, VIII ZR 168/03).
//!
//! Dazu je verschicktem Schreiben eine Zeile, bis die Nachzahlung eingegangen oder das Guthaben
//! ausgezahlt ist (`crate::payment`).

use std::collections::{HashMap, HashSet};

use common::{
    access,
    due::{self, Row},
};
use tokio_postgres::GenericClient;

use crate::{
    calc::Contract,
    date::Date,
    format::euro,
    model::{self, Property, Statement},
    payment::{self, Payment},
    web::{AppError, Shared},
};

const SCHEMA: &str = "operating_costs";
const KIND: &str = "statement";
const PAYMENT: &str = "payment";
/// So lange nach dem Versand soll eine Nachzahlung da oder ein Guthaben ausgezahlt sein. Für die
/// Nachzahlung wie der Verzug nach § 286 Abs. 3 BGB.
const PAYMENT_DAYS: i64 = 30;
/// Ältere Abrechnungen bekommen keine neue Aufgabe
const PAYMENT_LIMIT: i64 = 365;

/// Stand der Schreiben einer Abrechnung
#[derive(Clone, Copy, Debug, Default)]
struct Letters {
    count: i64,
    generated: i64,
    sent: i64,
    /// Schreiben, deren Mail unzustellbar zurückkam und die seither nicht verschickt sind, und
    /// der Tag der letzten
    returned: i64,
    returned_on: Option<Date>,
}

pub async fn refresh(state: Shared) -> Result<(), AppError> {
    let db = state.db().await?;
    // Ohne Leserecht bleibt der letzte Stand stehen
    if !access::all_readable(&**db, "rent_check", &["contracts", "amounts"]).await?
        || !access::all_readable(&**db, "properties", &["properties", "units"]).await?
        || !payment::readable(&**db).await?
    {
        return Ok(());
    }
    let today = model::today(&**db).await?;
    let known: HashSet<(i32, String)> = due::known(&**db, SCHEMA, KIND)
        .await?
        .into_iter()
        .map(|(property, occasion)| {
            let end = occasion.split('/').next().unwrap_or_default().to_owned();
            (property, end)
        })
        .collect();
    let letters: HashMap<i32, Letters> = db
        .query(
            "SELECT statement_id, count(*), count(generated_at), count(sent),
                    count(mail_returned_at) FILTER (WHERE sent IS NULL),
                    to_char(max(mail_returned_at AT TIME ZONE 'Europe/Berlin')
                                FILTER (WHERE sent IS NULL), 'YYYY-MM-DD')
             FROM (SELECT *, coalesce(mailed_at::date, posted_on) AS sent
                   FROM operating_costs.letters) l
             GROUP BY statement_id",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            let letters = Letters {
                count: row.get(1),
                generated: row.get(2),
                sent: row.get(3),
                returned: row.get(4),
                returned_on: row.get::<_, Option<&str>>(5).and_then(Date::parse),
            };
            (row.get(0), letters)
        })
        .collect();
    let statements = model::statements(&**db, None).await?;
    let mut rows = Vec::new();
    for property in model::properties(&**db).await? {
        let units: Vec<i32> = model::units(&**db, property.id)
            .await?
            .iter()
            .filter(|unit| unit.is_default())
            .map(|unit| unit.id)
            .collect();
        let contracts: Vec<Contract> = model::contracts(&**db, &units)
            .await?
            .into_iter()
            .map(|contract| contract.calc)
            .collect();
        let own: Vec<(&Statement, Letters)> = statements
            .iter()
            .filter(|statement| statement.property_id == property.id)
            .map(|statement| {
                let letters = letters.get(&statement.id).copied().unwrap_or_default();
                (statement, letters)
            })
            .collect();
        let known = |end: Date| known.contains(&(property.id, end.iso()));
        rows.extend(self::rows(&property, &own, &contracts, known, today));
    }
    rows.extend(payment_rows(&**db, today).await?);
    due::replace(&**db, SCHEMA, &rows).await
}

/// Verschicktes Schreiben mit Nachzahlung oder Guthaben
struct Sent {
    letter: i32,
    tenant: String,
    property: String,
    from: Date,
    to: Date,
    on: Date,
}

async fn payment_rows(db: &impl GenericClient, today: Date) -> Result<Vec<Row>, AppError> {
    let known: HashSet<i32> = due::known(db, SCHEMA, PAYMENT)
        .await?
        .into_iter()
        .map(|(letter, _)| letter)
        .collect();
    let payments = payment::payments(db).await?;
    let sent = db
        .query(
            "SELECT l.id, l.tenant, p.name, to_char(s.period_from, 'YYYY-MM-DD'),
                    to_char(s.period_to, 'YYYY-MM-DD'),
                    to_char(coalesce((l.mailed_at AT TIME ZONE 'Europe/Berlin')::date,
                                     l.posted_on), 'YYYY-MM-DD')
             FROM operating_costs.letters l
             JOIN operating_costs.statements s ON s.id = l.statement_id
             JOIN properties.properties p ON p.id = s.property_id
             WHERE l.mailed_at IS NOT NULL OR l.posted_on IS NOT NULL
             ORDER BY s.period_to, l.tenant, l.id",
            &[],
        )
        .await?;
    Ok(sent
        .iter()
        .filter_map(|row| {
            let day = |index: usize| Date::parse(row.get(index));
            let sent = Sent {
                letter: row.get(0),
                tenant: row.get(1),
                property: row.get(2),
                from: day(3)?,
                to: day(4)?,
                on: day(5)?,
            };
            let payment = payments.get(&sent.letter)?;
            let recent = sent.on.days_until(today) <= PAYMENT_LIMIT;
            (payment.is_open() && (recent || known.contains(&sent.letter)))
                .then(|| payment_row(&sent, payment))
        })
        .collect())
}

fn payment_row(sent: &Sent, payment: &Payment) -> Row {
    let who = format!("{}, {}", sent.tenant, sent.property);
    let open = euro(payment.open().abs());
    let whole = euro(payment.due.abs());
    let period = period_text(sent.from, sent.to);
    let state = if payment.open() == payment.due {
        format!(
            "{whole} aus der Nebenkostenabrechnung {period}, verschickt am {}.",
            sent.on
        )
    } else {
        format!(
            "Noch {open} von {whole} aus der Nebenkostenabrechnung {period}, verschickt am {}.",
            sent.on
        )
    };
    let hint = "Erledigt sich, sobald der Umsatz in einer Kategorie mit der Kostenart Abrechnung \
                steht. Bar Gezahltes oder Verrechnetes beim Schreiben vermerken.";
    Row {
        kind: PAYMENT,
        reference: sent.letter,
        occasion: sent.to.iso(),
        title: if payment.is_refund() {
            format!("Guthaben auszahlen: {who}")
        } else {
            format!("Nachzahlung prüfen: {who}")
        },
        note: format!("{state} {hint}"),
        due: sent.on.add_days(PAYMENT_DAYS),
        links: vec![(
            "Schreiben",
            format!("/nebenkosten/schreiben/{}#zahlung", sent.letter),
        )],
        repeat: None,
    }
}

/// „2025“ für ein Kalenderjahr, sonst „01.06.2025 – 31.05.2026“
fn period_text(from: Date, to: Date) -> String {
    let whole_year = (from.month, from.day, to.month, to.day) == (1, 1, 12, 31);
    if whole_year && from.year == to.year {
        from.year.to_string()
    } else {
        format!("{from} – {to}")
    }
}

/// Ein Lauf gleich nach einer Änderung, Fehler stehen nur im Log
pub async fn refresh_logged(state: &Shared) {
    if let Err(error) = refresh(state.clone()).await {
        eprintln!("Abrechnungsfristen nicht berechnet: {error}");
    }
}

/// Soll ein Mieter im Zeitraum Vorauszahlungen leisten?
fn has_prepayments(contracts: &[Contract], from: Date, to: Date) -> bool {
    contracts.iter().any(|contract| {
        let first = contract.start.max(from);
        let last = contract.end.map_or(to, |end| end.min(to));
        contract.amounts.iter().enumerate().any(|(index, amount)| {
            let next = contract.amounts.get(index + 1);
            amount.prepayment > 0
                && first <= last
                && amount.from <= last
                && next.is_none_or(|next| next.from > first)
        })
    })
}

/// Ende der Frist: zwölf Monate nach dem Zeitraum
fn deadline(to: Date) -> Date {
    to.add_days(1).add_months(12).add_days(-1)
}

fn rows(
    property: &Property,
    statements: &[(&Statement, Letters)],
    contracts: &[Contract],
    known: impl Fn(Date) -> bool,
    today: Date,
) -> Vec<Row> {
    let current = |to: Date| to < today && (deadline(to) >= today || known(to));
    let mut rows: Vec<Row> = Vec::new();
    for (statement, letters) in statements {
        let open = if letters.count == 0 {
            has_prepayments(contracts, statement.from, statement.to)
        } else {
            letters.sent < letters.count
        };
        if !open || !current(statement.to) {
            continue;
        }
        let mut state = format!(
            "{} von {} Schreiben verschickt, {} erzeugt.",
            letters.sent, letters.count, letters.generated
        );
        let mut occasion = statement.to.iso();
        if let Some(day) = letters.returned_on {
            state.push_str(&format!(
                " Eine Mail kam am {day} als unzustellbar zurück, dieses Schreiben noch einmal \
                 verschicken."
            ));
            // Fehlt nur noch, was zurückkam, war die Aufgabe schon erledigt: ein neuer Anlass
            if letters.returned == letters.count - letters.sent {
                occasion.push_str(&format!("/{}", day.iso()));
            }
        }
        state.push_str(" Was mit der Post rausging, dort als verschickt vermerken.");
        rows.push(row(
            property,
            (statement.from, statement.to),
            occasion,
            &state,
            (
                "Abrechnung",
                format!("/nebenkosten/abrechnungen/{}", statement.id),
            ),
        ));
    }
    // Der letzte abgelaufene Zeitraum und der davor, soweit keine Abrechnung bis zum Ende reicht
    let last = property.last_complete_period(today);
    let before = property.period_containing(last.0.add_days(-1));
    for (from, to) in [last, before] {
        let covered = statements
            .iter()
            .filter(|(statement, _)| statement.from <= to && statement.to >= from)
            .map(|(statement, _)| statement.to)
            .max();
        let from = covered.map_or(from, |day| day.add_days(1).max(from));
        if from <= to && current(to) && has_prepayments(contracts, from, to) {
            rows.push(row(
                property,
                (from, to),
                to.iso(),
                "Für den Zeitraum gibt es noch keine Abrechnung.",
                (
                    "Abrechnung anlegen",
                    format!("/nebenkosten/abrechnungen/neu?objekt={}", property.id),
                ),
            ));
        }
    }
    // Zwei Abrechnungen mit demselben Ende wären dieselbe Aufgabe
    let mut seen = HashSet::new();
    rows.retain(|row| seen.insert(row.occasion.clone()));
    rows
}

fn row(
    property: &Property,
    (from, to): (Date, Date),
    occasion: String,
    state: &str,
    link: (&'static str, String),
) -> Row {
    let period = period_text(from, to);
    let deadline = deadline(to);
    Row {
        kind: KIND,
        reference: property.id,
        occasion,
        title: format!("Nebenkostenabrechnung {period}, {}", property.name),
        note: format!(
            "{state} Bis zum {deadline} muss sie bei den Mietern sein, danach sind Nachzahlungen \
             ausgeschlossen (§ 556 Abs. 3 BGB)."
        ),
        due: deadline,
        links: vec![link],
        repeat: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::Amount;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn contract(start: &str, end: Option<&str>, amounts: &[(&str, i64)]) -> Contract {
        Contract {
            id: 1,
            tenant: "Erika".into(),
            unit_id: 1,
            start: d(start),
            end: end.map(d),
            amounts: amounts
                .iter()
                .map(|(from, prepayment)| Amount {
                    from: d(from),
                    prepayment: *prepayment,
                })
                .collect(),
        }
    }

    #[test]
    fn only_with_prepayments_in_the_period() {
        let year = (d("2025-01-01"), d("2025-12-31"));
        let check = |contract: Contract| has_prepayments(&[contract], year.0, year.1);
        assert!(check(contract("2020-01-01", None, &[("2020-01-01", 100)])));
        assert!(!check(contract("2020-01-01", None, &[("2020-01-01", 0)])));
        assert!(!check(contract(
            "2020-01-01",
            Some("2024-12-31"),
            &[("2020-01-01", 100)]
        )));
        assert!(!check(contract("2026-01-01", None, &[("2026-01-01", 100)])));
        // Umstellung auf eine Pauschale zu Beginn des Zeitraums, danach und davor
        for (month, expected) in [("2025-01-01", false), ("2025-02-01", true)] {
            let amounts = [("2020-01-01", 100), (month, 0)];
            assert_eq!(
                check(contract("2020-01-01", None, &amounts)),
                expected,
                "{month}"
            );
        }
        let later = [("2020-01-01", 0), ("2025-12-01", 100)];
        assert!(check(contract("2020-01-01", None, &later)));
    }

    #[test]
    fn deadline_is_twelve_months_after_the_period() {
        assert_eq!(deadline(d("2025-12-31")), d("2026-12-31"));
        assert_eq!(deadline(d("2024-02-29")), d("2025-02-28"));
    }
}
