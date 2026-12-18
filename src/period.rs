//! Leistungszeitraum für Belege aus Umsätzen. Jede Kostenposition hat eine Abrechnungsart
//! (monatlich bis jährlich). Ein Umsatz setzt die Kette der Belege seiner Art fort: gleicher
//! Empfänger und ähnlicher Betrag. So bekommen zwei Versicherungen mit verschiedenen
//! Versicherungsjahren je ihre eigene Kette, und eine Jahresrechnung verdrängt keinen
//! monatlichen Abschlag. Ohne passende Kette zählt der Zeitraum, in dem gebucht wurde.

use crate::date::Date;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Billing {
    Monthly,
    Quarterly,
    HalfYearly,
    Yearly,
}

impl Billing {
    pub const ALL: [Self; 4] = [
        Self::Monthly,
        Self::Quarterly,
        Self::HalfYearly,
        Self::Yearly,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Monthly => "monthly",
            Self::Quarterly => "quarterly",
            Self::HalfYearly => "half_yearly",
            Self::Yearly => "yearly",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.code() == code.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Monthly => "monatlich",
            Self::Quarterly => "vierteljährlich",
            Self::HalfYearly => "halbjährlich",
            Self::Yearly => "jährlich",
        }
    }

    pub fn months(self) -> i32 {
        match self {
            Self::Monthly => 1,
            Self::Quarterly => 3,
            Self::HalfYearly => 6,
            Self::Yearly => 12,
        }
    }

    /// So viele Tage darf eine Zahlung vor dem Beginn ihres Zeitraums gebucht sein
    fn early_days(self) -> i64 {
        match self {
            Self::Monthly => 15,
            _ => 31,
        }
    }

    /// Zeitraum, der an `from` beginnt
    pub fn period_from(self, from: Date) -> (Date, Date) {
        (from, from.add_months(self.months()).add_days(-1))
    }

    /// Monat, Quartal, Halbjahr der Buchung; jährlich zwölf Monate ab dem Buchungsmonat,
    /// weil Jahresbeiträge (Versicherungen) zu Beginn ihres Jahres fällig sind
    fn period_of(self, booked: Date) -> (Date, Date) {
        let month = match self {
            Self::Yearly => booked.month,
            _ => {
                let months = self.months() as u32;
                (booked.month - 1) / months * months + 1
            }
        };
        self.period_from(Date {
            month,
            day: 1,
            ..booked
        })
    }
}

/// Ein schon vorhandener Beleg der Position
#[derive(Clone, Debug)]
pub struct Known {
    pub from: Date,
    pub to: Date,
    pub amount: i64,
    /// Empfänger des Umsatzes, leer bei Belegen von Hand
    pub counterparty: String,
}

/// Erstes Wort des Empfängers in Kleinbuchstaben: "STAWAG - Stadt- und …" und "STAWAG" sind
/// derselbe
pub fn counterparty_key(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or_default()
        .to_lowercase()
}

/// Abweichung der Beträge in Promille des größeren, `None` bei verschiedenem Vorzeichen
fn deviation(a: i64, b: i64) -> Option<i64> {
    if a.signum() != b.signum() {
        return None;
    }
    let (a, b) = (a.abs(), b.abs());
    let larger = a.max(b);
    if larger == 0 {
        return Some(0);
    }
    Some((a - b).abs() * 1000 / larger)
}

/// Höchste Abweichung zweier Zahlungen derselben Art: Abschläge und Beiträge steigen, aber
/// selten um mehr als ein Viertel
const SAME_KIND: i64 = 250;

fn same_kind(known: &Known, amount: i64, counterparty: &str) -> Option<i64> {
    let same_payee = known.counterparty.is_empty()
        || counterparty.is_empty()
        || known.counterparty == counterparty;
    deviation(known.amount, amount).filter(|d| same_payee && *d <= SAME_KIND)
}

/// Leistungszeitraum einer Zahlung über `amount` an `counterparty` (siehe
/// [`counterparty_key`]), gebucht am `booked`
pub fn for_payment(
    billing: Billing,
    known: &[Known],
    booked: Date,
    amount: i64,
    counterparty: &str,
) -> (Date, Date) {
    known
        .iter()
        .filter_map(|previous| {
            let deviation = same_kind(previous, amount, counterparty)?;
            let next = billing.period_from(previous.to.add_days(1));
            // die Kette geht schon weiter
            let continued = known
                .iter()
                .any(|k| k.from == next.0 && same_kind(k, previous.amount, counterparty).is_some());
            let fits = next.0.add_days(-billing.early_days()) <= booked && booked <= next.1;
            (!continued && fits).then(|| ((deviation, next.0.days_until(booked).abs()), next))
        })
        .min_by_key(|(rank, _)| *rank)
        .map_or_else(|| billing.period_of(booked), |(_, next)| next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    fn known(from: &str, to: &str, amount: i64, counterparty: &str) -> Known {
        Known {
            from: d(from),
            to: d(to),
            amount,
            counterparty: counterparty.into(),
        }
    }

    fn p(from: &str, to: &str) -> (Date, Date) {
        (d(from), d(to))
    }

    #[test]
    fn without_a_chain_the_period_of_the_booking() {
        let none = [];
        assert_eq!(
            for_payment(Billing::Monthly, &none, d("2025-09-30"), 7000, "stawag"),
            p("2025-09-01", "2025-09-30")
        );
        assert_eq!(
            for_payment(Billing::Quarterly, &none, d("2025-08-15"), 7000, ""),
            p("2025-07-01", "2025-09-30")
        );
        assert_eq!(
            for_payment(Billing::HalfYearly, &none, d("2025-08-15"), 7000, ""),
            p("2025-07-01", "2025-12-31")
        );
        assert_eq!(
            for_payment(Billing::Yearly, &none, d("2025-03-14"), 30000, ""),
            p("2025-03-01", "2026-02-28")
        );
    }

    #[test]
    fn monthly_payments_follow_each_other() {
        // Abschlag für Oktober schon am 30.09. gebucht (Wochenende)
        let september = [known("2025-09-01", "2025-09-30", 7000, "stawag")];
        assert_eq!(
            for_payment(
                Billing::Monthly,
                &september,
                d("2025-10-01"),
                7000,
                "stawag"
            ),
            p("2025-10-01", "2025-10-31")
        );
        assert_eq!(
            for_payment(
                Billing::Monthly,
                &september,
                d("2025-09-29"),
                7000,
                "stawag"
            ),
            p("2025-10-01", "2025-10-31")
        );
        // die Jahresrechnung gehört nicht zur Kette der Abschläge
        assert_eq!(
            for_payment(
                Billing::Monthly,
                &september,
                d("2025-10-10"),
                10716,
                "stawag"
            ),
            p("2025-10-01", "2025-10-31")
        );
        let with_bill = [
            known("2025-09-01", "2025-09-30", 7000, "stawag"),
            known("2025-10-01", "2025-10-31", 10716, "stawag"),
        ];
        assert_eq!(
            for_payment(
                Billing::Monthly,
                &with_bill,
                d("2025-10-30"),
                7000,
                "stawag"
            ),
            p("2025-10-01", "2025-10-31")
        );
    }

    #[test]
    fn two_insurances_keep_their_own_years() {
        let known = [
            known("2025-01-01", "2025-12-31", 82000, "allianz"),
            known("2025-04-15", "2026-04-14", 9500, "allianz"),
        ];
        assert_eq!(
            for_payment(Billing::Yearly, &known, d("2026-04-02"), 9900, "allianz"),
            p("2026-04-15", "2027-04-14")
        );
        assert_eq!(
            for_payment(Billing::Yearly, &known, d("2026-01-05"), 85000, "allianz"),
            p("2026-01-01", "2026-12-31")
        );
        // anderer Versicherer: eigene Kette ab dem Buchungsmonat
        assert_eq!(
            for_payment(Billing::Yearly, &known, d("2026-04-02"), 9900, "huk"),
            p("2026-04-01", "2027-03-31")
        );
    }

    #[test]
    fn names_the_payee_by_its_first_word() {
        assert_eq!(
            counterparty_key("STAWAG - Stadt- und Stadteregionswerke Aachen AG"),
            "stawag"
        );
        assert_eq!(counterparty_key(" STAWAG"), "stawag");
        assert_eq!(counterparty_key(""), "");
    }
}
