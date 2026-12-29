//! Verfolgt, ob Nachzahlungen eingegangen und Guthaben ausgezahlt sind. Die Zahlungen stehen in
//! den Umsätzen: in Kategorien mit der Kostenart Abrechnung (Zuordnung in `common::settlements`,
//! wie bei der Steuer) oder zusammen mit der Miete. Was dort nicht vorkommt, etwa bar gezahlt oder
//! verrechnet, lässt sich am Schreiben von Hand vermerken.

use std::collections::HashMap;

use common::{
    access::all_readable,
    settlements::{SETTLEMENT_DAYS, Settlements},
};
use tokio_postgres::GenericClient;

use crate::{date::Date, format::euro, web::AppError};

/// Wie eine Zahlung ohne Umsatz erledigt wurde: Wert im Formular und Beschriftung
pub const WAYS: [(&str, &str); 5] = [
    ("bar", "bar gezahlt"),
    ("miete", "mit der Miete verrechnet"),
    ("kaution", "mit der Kaution verrechnet"),
    ("erlassen", "erlassen oder ausgebucht"),
    ("sonst", "anders erledigt"),
];

pub fn way_label(code: &str) -> &'static str {
    WAYS.iter()
        .find(|(value, _)| *value == code)
        .map_or("erledigt", |(_, label)| label)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Partial,
    Done,
    /// Mehr gezahlt als abgerechnet
    Over,
}

/// Von Hand vermerkt
#[derive(Clone, Debug)]
pub struct Manual {
    pub on: Date,
    /// Ohne Vorzeichen
    pub amount: i64,
    pub how: String,
}

/// Stand der Zahlung zu einem erzeugten Schreiben mit Nachzahlung oder Guthaben
#[derive(Clone, Debug, Default)]
pub struct Payment {
    /// Nachzahlung positiv, Guthaben negativ
    pub due: i64,
    /// Umsätze: Buchungstag, wer, Betrag
    pub transfers: Vec<(String, String, i64)>,
    pub manual: Option<Manual>,
}

impl Payment {
    pub fn is_refund(&self) -> bool {
        self.due < 0
    }

    /// Was noch fehlt, im Vorzeichen wie `due`; anderes Vorzeichen: zu viel gezahlt
    pub fn open(&self) -> i64 {
        let paid: i64 = self.transfers.iter().map(|(_, _, amount)| amount).sum();
        let manual = self.manual.as_ref().map_or(0, |manual| manual.amount);
        self.due - paid - manual * self.due.signum()
    }

    pub fn state(&self) -> State {
        let open = self.open();
        if open == 0 {
            State::Done
        } else if open.signum() != self.due.signum() {
            State::Over
        } else if self.transfers.is_empty() && self.manual.is_none() {
            State::Open
        } else {
            State::Partial
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self.state(), State::Open | State::Partial)
    }

    /// Kurzer Stand mit der Farbe der Marke
    pub fn chip(&self) -> (&'static str, String) {
        let open = euro(self.open().abs());
        match self.state() {
            State::Open if self.is_refund() => ("late", "noch nicht ausgezahlt".into()),
            State::Open => ("late", "noch nicht gezahlt".into()),
            State::Partial => ("late", format!("noch {open} offen")),
            State::Over => ("off", format!("{open} zu viel")),
            State::Done => (
                "ok",
                match (self.transfers.last(), &self.manual) {
                    (_, Some(manual)) => way_label(&manual.how).to_owned(),
                    (Some((date, _, _)), _) if self.is_refund() => format!("ausgezahlt {date}"),
                    (Some((date, _, _)), _) => format!("gezahlt {date}"),
                    (None, None) => "erledigt".to_owned(),
                },
            ),
        }
    }
}

/// Alles, was die Zuordnung braucht, ist lesbar
pub async fn readable(db: &impl GenericClient) -> Result<bool, AppError> {
    Ok(all_readable(db, "bank", &["transactions"]).await?
        && all_readable(db, "categorization", &["assignments"]).await?
        && all_readable(db, "rules", &["categories", "periods"]).await?
        && all_readable(db, "rent_check", &["contracts", "amounts"]).await?
        && all_readable(db, "properties", &["properties", "units"]).await?)
}

/// Stand je Schreiben. Zugeordnet wird immer über alle Abrechnungen, damit eine Zahlung nur einmal
/// zählt. Sind die Umsätze nicht lesbar, bleiben die Vermerke von Hand.
pub async fn payments(db: &impl GenericClient) -> Result<HashMap<i32, Payment>, AppError> {
    let mut payments: HashMap<i32, Payment> = db
        .query(
            "SELECT id, round(balance * -100)::bigint, to_char(settled_on, 'YYYY-MM-DD'),
                    round(settled_amount * 100)::bigint, settled_how
             FROM operating_costs.letters
             WHERE generated_at IS NOT NULL AND round(balance, 2) <> 0",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            let on = row.get::<_, Option<&str>>(2).and_then(Date::parse);
            let payment = Payment {
                due: row.get(1),
                transfers: Vec::new(),
                manual: on.map(|on| Manual {
                    on,
                    amount: row.get::<_, Option<i64>>(3).unwrap_or(0),
                    how: row.get(4),
                }),
            };
            (row.get(0), payment)
        })
        .collect();
    if payments.is_empty() || !readable(db).await? {
        return Ok(payments);
    }
    let settlements = Settlements::load(db).await?;
    for (transfer, found) in settlements.transfers.iter().zip(&settlements.matches) {
        let Some(letter) = found.letter.map(|index| &settlements.letters[index]) else {
            continue;
        };
        if let Some(payment) = payments.get_mut(&letter.id) {
            payment.transfers.push((
                transfer.date.clone(),
                transfer.counterparty.trim().to_owned(),
                transfer.amount,
            ));
        }
    }
    // Der Rest steckt vielleicht in der Miete: genau der Betrag in der Kategorie des Mieters, oder
    // die Miete plus Nachzahlung oder minus Guthaben
    let missing: Vec<i32> = payments
        .iter()
        .filter(|(_, payment)| payment.transfers.is_empty())
        .map(|(id, _)| *id)
        .collect();
    for row in db
        .query(
            "SELECT DISTINCT ON (l.id) l.id, to_char(t.booking_date, 'DD.MM.YYYY'),
                    coalesce(t.counterparty_name, '')
             FROM operating_costs.letters l
             JOIN operating_costs.statements s ON s.id = l.statement_id
             JOIN rent_check.contracts k ON k.id = l.contract_id
             JOIN categorization.assignments a ON a.category_id = k.category_id
             JOIN bank.transactions t ON t.id = a.transaction_id
             WHERE l.id = ANY($1)
               AND t.booking_date BETWEEN s.letter_date AND s.letter_date + $2::int
               AND (t.amount = -round(l.balance, 2)
                    OR EXISTS (
                        SELECT FROM rent_check.amounts am
                        WHERE am.contract_id = k.id
                          AND t.amount + round(l.balance, 2) = am.base_rent + am.prepayment
                          -- Miete des Monats, früh gezahlte auch schon die des nächsten
                          AND am.valid_from <= t.booking_date + k.early_days
                          AND NOT EXISTS (SELECT FROM rent_check.amounts later
                                          WHERE later.contract_id = k.id
                                            AND later.valid_from > am.valid_from
                                            AND later.valid_from <= t.booking_date)))
             ORDER BY l.id, t.booking_date, t.id",
            &[&missing, &SETTLEMENT_DAYS],
        )
        .await?
    {
        if let Some(payment) = payments.get_mut(&row.get(0)) {
            let due = payment.due;
            let who = row.get::<_, &str>(2).trim();
            let text = [who, "mit der Miete"]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            payment.transfers.push((row.get(1), text, due));
        }
    }
    Ok(payments)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payment(due: i64, transfers: &[i64], manual: Option<i64>) -> Payment {
        Payment {
            due,
            transfers: transfers
                .iter()
                .map(|amount| ("03.08.2026".into(), "Erika".into(), *amount))
                .collect(),
            manual: manual.map(|amount| Manual {
                on: Date::parse("2026-08-10").unwrap(),
                amount,
                how: "bar".into(),
            }),
        }
    }

    #[test]
    fn tells_what_is_still_open() {
        for (payment, open, state, chip) in [
            (
                payment(5_000, &[], None),
                5_000,
                State::Open,
                "noch nicht gezahlt",
            ),
            (
                payment(-5_000, &[], None),
                -5_000,
                State::Open,
                "noch nicht ausgezahlt",
            ),
            (
                payment(5_000, &[2_000], None),
                3_000,
                State::Partial,
                "noch 30,00\u{a0}€ offen",
            ),
            (
                payment(5_000, &[2_000, 3_000], None),
                0,
                State::Done,
                "gezahlt 03.08.2026",
            ),
            (
                payment(-5_000, &[-5_000], None),
                0,
                State::Done,
                "ausgezahlt 03.08.2026",
            ),
            (
                payment(-5_000, &[-6_000], None),
                1_000,
                State::Over,
                "10,00\u{a0}€ zu viel",
            ),
            (
                payment(-5_000, &[-2_000], Some(3_000)),
                0,
                State::Done,
                "bar gezahlt",
            ),
        ] {
            assert_eq!(payment.open(), open);
            assert_eq!(payment.state(), state);
            assert_eq!(payment.chip().1, chip);
        }
    }
}
