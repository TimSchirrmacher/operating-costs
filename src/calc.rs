//! Rechnung der Nebenkostenabrechnung, ohne Datenbank.
//!
//! - Ein Beleg zählt tagesgenau mit dem Teil seines Leistungszeitraums, der in den
//!   Abrechnungszeitraum fällt (Leistungsprinzip).
//! - Jede Einheit zerfällt im Zeitraum in Abschnitte: Mietverhältnisse und Leerstand. Den
//!   Anteil des Leerstands trägt der Vermieter.
//! - Fläche und Einheiten verteilen nach Tagen der Mietzeit, Verbrauch nach Zählerständen.
//!   Einzelbeträge, etwa Heizkosten laut Heizkostenabrechnung, gehen direkt an das
//!   Mietverhältnis.
//!
//! Beträge in Cent, Flächen, Mengen und Zählerstände in Hundertsteln.

use std::collections::{BTreeMap, BTreeSet};

use crate::date::Date;

/// Liegt der nächste Zählerstand höchstens so viele Tage neben dem gesuchten Tag und gibt es
/// auf der anderen Seite keinen, gilt er für diesen Tag.
pub const TOLERANCE_DAYS: i64 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Area,
    Units,
    Consumption,
    Direct,
}

impl Key {
    pub const ALL: [Self; 4] = [Self::Area, Self::Units, Self::Consumption, Self::Direct];

    pub fn code(self) -> &'static str {
        match self {
            Self::Area => "area",
            Self::Units => "units",
            Self::Consumption => "consumption",
            Self::Direct => "direct",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Area => "Wohnfläche",
            Self::Units => "Wohneinheiten",
            Self::Consumption => "Verbrauch laut Zähler",
            Self::Direct => "Einzelbetrag je Mietverhältnis",
        }
    }

    /// Verbrauchsunabhängig: wird nach Tagen auf die Mietzeit verteilt
    pub fn by_time(self) -> bool {
        matches!(self, Self::Area | Self::Units)
    }
}

#[derive(Clone, Debug)]
pub struct Unit {
    pub id: i32,
    pub name: String,
    /// Hundertstel m²
    pub area: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Amount {
    /// Monatserster
    pub from: Date,
    pub prepayment: i64,
}

#[derive(Clone, Debug)]
pub struct Contract {
    pub id: i32,
    pub tenant: String,
    pub unit_id: i32,
    /// Erster Tag der Mietzeit
    pub start: Date,
    /// Letzter Tag der Mietzeit
    pub end: Option<Date>,
    /// Sollmieten nach Monat sortiert
    pub amounts: Vec<Amount>,
}

impl Contract {
    pub fn amount_at(&self, month: Date) -> Option<&Amount> {
        self.amounts.iter().take_while(|a| a.from <= month).last()
    }
}

#[derive(Clone, Debug)]
pub struct Position {
    pub id: i32,
    pub name: String,
    pub key: Key,
    /// Art der Zähler bei Verbrauch, z. B. "Wasser"
    pub meter_kind: String,
}

#[derive(Clone, Debug)]
pub struct Cost {
    pub id: i32,
    pub position_id: i32,
    /// Betrag in Millionstel Cent: genau, auch wenn eine Rechnung wie `1699,13 * 85 / 365`
    /// nicht auf Cent aufgeht. Gerundet wird erst die Summe der Position.
    pub micro: i128,
    /// Leistungszeitraum
    pub from: Date,
    pub to: Date,
}

/// Millionstel Cent je Cent
pub const MICRO: i128 = 1_000_000;

#[derive(Clone, Debug)]
pub struct Meter {
    pub id: i32,
    /// Leer: Hauptzähler des Objekts, nur zur Kontrolle
    pub unit_id: Option<i32>,
    pub kind: String,
    pub name: String,
    pub installed: Option<Date>,
    pub removed: Option<Date>,
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub meter_id: i32,
    /// Stand am Ende dieses Tages
    pub date: Date,
    pub value: i64,
    /// Von der Zählerverwaltung zu einem Stichtag geschätzt, nicht abgelesen
    pub estimated: bool,
}

pub struct Input<'a> {
    pub from: Date,
    pub to: Date,
    /// Einheiten der Abrechnung
    pub units: &'a [Unit],
    pub contracts: &'a [Contract],
    pub positions: &'a [Position],
    pub costs: &'a [Cost],
    pub meters: &'a [Meter],
    pub readings: &'a [Reading],
    /// Einzelbeträge: (Mietverhältnis, Position) → Cent
    pub direct: &'a BTreeMap<(i32, i32), i64>,
    /// Einzelbeträge des Leerstands: (Einheit, erster Tag, Position) → Cent, etwa der Anteil
    /// leerer Wohnungen laut Heizkostenabrechnung
    pub vacancy_direct: &'a BTreeMap<(i32, Date, i32), i64>,
    /// Abweichend angesetzte Summe der Vorauszahlungen je Mietverhältnis
    pub prepayment_override: &'a BTreeMap<i32, i64>,
}

/// Ein Beleg, soweit er in den Zeitraum fällt
#[derive(Clone, Debug)]
pub struct Prorated {
    pub cost_id: i32,
    /// Tage im Abrechnungszeitraum
    pub days: i64,
    /// Tage des Leistungszeitraums
    pub service_days: i64,
    /// Anteil im Zeitraum, gerundet
    pub amount: i64,
}

#[derive(Clone, Debug)]
pub struct Total {
    pub position_id: i32,
    pub key: Key,
    /// Kosten im Zeitraum laut Belegen
    pub cost: i64,
    pub prorated: Vec<Prorated>,
    /// Summe des Schlüssels: Fläche, Einheiten oder Verbrauch; bei Einzelbeträgen keine
    pub quantity: Option<i64>,
    /// Verbrauch laut Hauptzähler, zur Kontrolle
    pub main_meter: Option<i64>,
    /// Auf Mietverhältnisse verteilt
    pub tenants: i64,
    /// Anteil des Leerstands
    pub vacancy: i64,
}

impl Total {
    /// Gesamtkosten in den Schreiben: bei Einzelbeträgen ohne Belege deren Summe, mit dem
    /// Leerstand
    pub fn billed(&self) -> i64 {
        if self.key == Key::Direct && self.prorated.is_empty() {
            self.tenants + self.vacancy
        } else {
            self.cost
        }
    }
}

#[derive(Clone, Debug)]
pub struct Line {
    pub position_id: i32,
    /// Anteil am Schlüssel; bei Einzelbeträgen keiner
    pub quantity: Option<i64>,
    pub share: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Prepayments {
    /// Gleiche Monate zusammengefasst: (Anzahl Monate, Betrag)
    pub parts: Vec<(i64, i64)>,
    pub total: i64,
    pub overridden: bool,
}

impl Prepayments {
    pub fn months(&self) -> i64 {
        self.parts.iter().map(|(months, _)| months).sum()
    }
}

/// Abschnitt einer Einheit: ein Mietverhältnis oder Leerstand
#[derive(Clone, Debug)]
pub struct Part {
    pub unit_id: i32,
    pub contract_id: Option<i32>,
    pub from: Date,
    pub to: Date,
    pub days: i64,
    pub lines: Vec<Line>,
    pub cost: i64,
    pub prepayments: Prepayments,
    /// Vorauszahlungen minus Kosten: positiv Guthaben, negativ Nachzahlung
    pub balance: i64,
    /// Fehler nur dieses Mietverhältnisses, z. B. ein fehlender Einzelbetrag
    pub errors: Vec<String>,
}

impl Part {
    pub fn line(&self, position_id: i32) -> Option<&Line> {
        self.lines
            .iter()
            .find(|line| line.position_id == position_id)
    }

    pub fn is_partial(&self, period_days: i64) -> bool {
        self.days != period_days
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Tage des Abrechnungszeitraums
    pub days: i64,
    pub totals: Vec<Total>,
    pub parts: Vec<Part>,
    /// Fehler, die jedes Schreiben verhindern
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Outcome {
    pub fn part(&self, contract_id: i32) -> Option<&Part> {
        self.parts
            .iter()
            .find(|part| part.contract_id == Some(contract_id))
    }

    pub fn total(&self, position_id: i32) -> Option<&Total> {
        self.totals
            .iter()
            .find(|total| total.position_id == position_id)
    }

    /// Kosten aller Abschnitte zusammen, zur Kontrolle der Rundung
    pub fn distributed(&self) -> i64 {
        self.parts.iter().map(|part| part.cost).sum()
    }
}

/// Ganzzahlige Division, kaufmännisch gerundet
pub fn round_div(numerator: i128, denominator: i128) -> i64 {
    if denominator == 0 {
        return 0;
    }
    let magnitude = (2 * numerator.abs() + denominator.abs()) / (2 * denominator.abs());
    let negative = (numerator < 0) != (denominator < 0);
    let value = if negative { -magnitude } else { magnitude };
    i64::try_from(value).unwrap_or(if negative { i64::MIN } else { i64::MAX })
}

/// Tage von `from` bis einschließlich `to`
fn days(from: Date, to: Date) -> i64 {
    from.days_until(to) + 1
}

fn overlap(a: (Date, Date), b: (Date, Date)) -> i64 {
    let from = a.0.max(b.0);
    let to = a.1.min(b.1);
    if from > to { 0 } else { days(from, to) }
}

/// Anteil eines Belegs am Zeitraum: Tage darin und Betrag, auf Cent gerundet
pub fn prorate(amount: i64, service: (Date, Date), period: (Date, Date)) -> (i64, i64) {
    let inside = overlap(period, service);
    let service_days = days(service.0, service.1);
    (
        inside,
        round_div(
            i128::from(amount) * i128::from(inside),
            i128::from(service_days),
        ),
    )
}

/// Anteil eines Belegs am Zeitraum in Millionstel Cent
pub fn prorate_micro(cost: &Cost, period: (Date, Date)) -> i128 {
    i128::from(round_div(
        cost.micro * i128::from(overlap(period, (cost.from, cost.to))),
        i128::from(days(cost.from, cost.to)),
    ))
}

/// Millionstel Cent auf ganze Cent
pub fn cents(micro: i128) -> i64 {
    round_div(micro, MICRO)
}

/// Tage des Zeitraums, die mindestens ein Leistungszeitraum abdeckt
pub fn covered_days(services: &[(Date, Date)], period: (Date, Date)) -> i64 {
    let mut services: Vec<(Date, Date)> = services
        .iter()
        .map(|(from, to)| ((*from).max(period.0), (*to).min(period.1)))
        .filter(|(from, to)| from <= to)
        .collect();
    services.sort();
    let mut covered = 0;
    let mut cursor: Option<Date> = None;
    for (from, to) in services {
        let start = cursor.map_or(from, |c| from.max(c.add_days(1)));
        if start <= to {
            covered += days(start, to);
        }
        cursor = Some(cursor.map_or(to, |c| c.max(to)));
    }
    covered
}

pub fn calculate(input: &Input) -> Outcome {
    let period = (input.from, input.to);
    let mut outcome = Outcome {
        days: days(input.from, input.to),
        ..Outcome::default()
    };
    let mut errors = BTreeSet::new();
    let unit_name = |id: i32| {
        input
            .units
            .iter()
            .find(|unit| unit.id == id)
            .map_or_else(|| format!("Einheit {id}"), |unit| unit.name.clone())
    };

    // Kosten im Zeitraum. Die Summe wird erst am Ende gerundet, wie in einer Tabelle.
    for position in input.positions {
        let mut micro: i128 = 0;
        let mut prorated = Vec::new();
        for cost in input.costs.iter().filter(|c| c.position_id == position.id) {
            let inside = overlap(period, (cost.from, cost.to));
            if inside == 0 {
                continue;
            }
            let service_days = days(cost.from, cost.to);
            micro += prorate_micro(cost, period);
            prorated.push(Prorated {
                cost_id: cost.id,
                days: inside,
                service_days,
                amount: round_div(
                    cost.micro * i128::from(inside),
                    i128::from(service_days) * MICRO,
                ),
            });
        }
        outcome.totals.push(Total {
            position_id: position.id,
            key: position.key,
            cost: cents(micro),
            prorated,
            quantity: None,
            main_meter: None,
            tenants: 0,
            vacancy: 0,
        });
    }

    // Abschnitte je Einheit
    for unit in input.units {
        let mut contracts: Vec<&Contract> = input
            .contracts
            .iter()
            .filter(|c| c.unit_id == unit.id)
            .filter(|c| c.start <= input.to && c.end.is_none_or(|end| end >= input.from))
            .collect();
        contracts.sort_by_key(|c| c.start);
        let mut cursor = input.from;
        let mut previous: Option<&Contract> = None;
        for contract in contracts {
            let mut from = contract.start.max(input.from);
            let to = contract.end.map_or(input.to, |end| end.min(input.to));
            if from < cursor {
                errors.insert(format!(
                    "{}: Die Mietverhältnisse {} und {} überschneiden sich. Bitte in der \
                     Eingangskontrolle korrigieren oder unter „Mietzeiten in dieser Abrechnung“ \
                     anpassen.",
                    unit.name,
                    previous.map_or("", |p| p.tenant.as_str()),
                    contract.tenant
                ));
                from = cursor;
            }
            if from > to {
                continue;
            }
            if from > cursor {
                outcome
                    .parts
                    .push(part(unit.id, None, cursor, from.add_days(-1)));
            }
            outcome
                .parts
                .push(part(unit.id, Some(contract.id), from, to));
            cursor = to.add_days(1);
            previous = Some(contract);
        }
        if cursor <= input.to {
            outcome.parts.push(part(unit.id, None, cursor, input.to));
        }
    }

    // Schlüssel
    let has = |key: Key| input.positions.iter().any(|p| p.key == key);
    if has(Key::Area) {
        for unit in input.units.iter().filter(|u| u.area.is_none_or(|a| a <= 0)) {
            errors.insert(format!(
                "{}: Die Wohnfläche fehlt. Bitte unter Objekte bei der Einheit eintragen.",
                unit.name
            ));
        }
    }
    let area_total: i64 = input.units.iter().filter_map(|u| u.area).sum();
    let unit_count = i64::try_from(input.units.len()).unwrap_or(0);

    let kinds: BTreeSet<&str> = input
        .positions
        .iter()
        .filter(|p| p.key == Key::Consumption)
        .map(|p| p.meter_kind.as_str())
        .collect();
    // Verbrauch je (Abschnitt, Zählerart)
    let mut consumption: BTreeMap<(usize, &str), i64> = BTreeMap::new();
    for kind in &kinds {
        if kind.is_empty() {
            errors.insert(
                "Eine Kostenposition mit Verbrauch hat keine Zählerart. Bitte bei der \
                 Kostenposition eintragen."
                    .into(),
            );
            continue;
        }
        for unit in input.units {
            let meters: Vec<&Meter> = input
                .meters
                .iter()
                .filter(|m| m.unit_id == Some(unit.id) && m.kind == *kind)
                .collect();
            if meters.is_empty() {
                errors.insert(format!(
                    "{}: Es gibt keinen Zähler der Art {kind}.",
                    unit.name
                ));
                continue;
            }
            for (index, part) in outcome.parts.iter().enumerate() {
                if part.unit_id != unit.id {
                    continue;
                }
                let mut sum = 0;
                for meter in &meters {
                    let label = format!("{} · {kind} {}", unit.name, meter.name);
                    match meter_consumption(meter, input.readings, part.from.add_days(-1), part.to)
                    {
                        Ok((value, notes)) => {
                            sum += value;
                            for note in notes {
                                outcome.warnings.push(format!("Zähler {label}: {note}"));
                            }
                        }
                        Err(message) => {
                            errors.insert(format!("Zähler {label}: {message}"));
                        }
                    }
                }
                consumption.insert((index, *kind), sum);
            }
        }
    }

    // Anteile
    let period_days = i128::from(outcome.days);
    for (index, part) in outcome.parts.iter_mut().enumerate() {
        let area = input
            .units
            .iter()
            .find(|u| u.id == part.unit_id)
            .and_then(|u| u.area)
            .unwrap_or(0);
        for (position, total) in input.positions.iter().zip(outcome.totals.iter_mut()) {
            let cost = i128::from(total.cost);
            let part_days = i128::from(part.days);
            let (quantity, share) = match position.key {
                Key::Area => {
                    total.quantity = Some(area_total);
                    let share = round_div(
                        cost * i128::from(area) * part_days,
                        i128::from(area_total) * period_days,
                    );
                    (Some(area), share)
                }
                Key::Units => {
                    total.quantity = Some(unit_count * 100);
                    let share = round_div(cost * part_days, i128::from(unit_count) * period_days);
                    (Some(100), share)
                }
                Key::Consumption => {
                    let kind = position.meter_kind.as_str();
                    let quantity = consumption.get(&(index, kind)).copied().unwrap_or(0);
                    let all: i64 = consumption
                        .iter()
                        .filter(|((_, k), _)| *k == kind)
                        .map(|(_, value)| value)
                        .sum();
                    total.quantity = Some(all);
                    (
                        Some(quantity),
                        round_div(cost * i128::from(quantity), i128::from(all)),
                    )
                }
                Key::Direct => {
                    let amount = match part.contract_id {
                        Some(contract) => input.direct.get(&(contract, position.id)),
                        None => input
                            .vacancy_direct
                            .get(&(part.unit_id, part.from, position.id)),
                    };
                    if part.contract_id.is_some() && amount.is_none() {
                        part.errors
                            .push(format!("Der Betrag für {} fehlt.", position.name));
                    }
                    (None, amount.copied().unwrap_or(0))
                }
            };
            if part.contract_id.is_some() {
                total.tenants += share;
            } else {
                total.vacancy += share;
            }
            part.cost += share;
            part.lines.push(Line {
                position_id: position.id,
                quantity,
                share,
            });
        }
    }
    for (position, total) in input.positions.iter().zip(outcome.totals.iter_mut()) {
        if position.key == Key::Consumption && total.cost != 0 && total.quantity == Some(0) {
            errors.insert(format!(
                "{}: Im Zeitraum wurde kein Verbrauch gemessen, die Kosten lassen sich nicht \
                 verteilen.",
                position.name
            ));
        }
        if position.key == Key::Consumption {
            total.main_meter = main_meter(input, &position.meter_kind);
        }
        if position.key != Key::Direct && total.prorated.is_empty() {
            outcome.warnings.push(format!(
                "{}: Für den Zeitraum gibt es keine Kosten.",
                position.name
            ));
        }
    }

    // Vorauszahlungen und Ergebnis
    for part in &mut outcome.parts {
        let Some(contract_id) = part.contract_id else {
            continue;
        };
        let contract = input.contracts.iter().find(|c| c.id == contract_id);
        let mut prepayments = Prepayments::default();
        let mut month = part.from.first_of_month();
        while month <= part.to {
            let amount = contract
                .and_then(|c| c.amount_at(month))
                .map_or(0, |a| a.prepayment);
            match prepayments.parts.last_mut() {
                Some((count, last)) if *last == amount => *count += 1,
                _ => prepayments.parts.push((1, amount)),
            }
            prepayments.total += amount;
            month = month.add_months(1);
        }
        if let Some(amount) = input.prepayment_override.get(&contract_id) {
            prepayments.total = *amount;
            prepayments.overridden = true;
        }
        part.balance = prepayments.total - part.cost;
        part.prepayments = prepayments;
    }

    for part in &outcome.parts {
        if part.contract_id.is_none() {
            continue;
        }
        let starts_mid_month = part.from.day != 1;
        let ends_mid_month = part.to != part.to.last_of_month();
        if starts_mid_month || ends_mid_month {
            outcome.warnings.push(format!(
                "{}: Die Mietzeit beginnt oder endet nicht am Monatsrand. Die Vorauszahlungen \
                 zählen volle Monate.",
                unit_name(part.unit_id)
            ));
        }
    }
    outcome.errors = errors.into_iter().collect();
    outcome.warnings.sort();
    outcome.warnings.dedup();
    outcome
}

fn part(unit_id: i32, contract_id: Option<i32>, from: Date, to: Date) -> Part {
    Part {
        unit_id,
        contract_id,
        from,
        to,
        days: days(from, to),
        lines: Vec::new(),
        cost: 0,
        prepayments: Prepayments::default(),
        balance: 0,
        errors: Vec::new(),
    }
}

/// Verbrauch laut Hauptzählern der Art im ganzen Zeitraum, wenn er sich bestimmen lässt
fn main_meter(input: &Input, kind: &str) -> Option<i64> {
    let meters: Vec<&Meter> = input
        .meters
        .iter()
        .filter(|m| m.unit_id.is_none() && m.kind == kind)
        .collect();
    if meters.is_empty() {
        return None;
    }
    let mut sum = 0;
    for meter in meters {
        sum += meter_consumption(meter, input.readings, input.from.add_days(-1), input.to)
            .ok()?
            .0;
    }
    Some(sum)
}

/// Verbrauch eines Zählers vom Ende des Tages `start` bis zum Ende des Tages `end`, begrenzt
/// auf seine Einbauzeit. Dazu Hinweise, wo ein Stand von einem nahen Tag übernommen wurde.
fn meter_consumption(
    meter: &Meter,
    readings: &[Reading],
    start: Date,
    end: Date,
) -> Result<(i64, Vec<String>), String> {
    let start = meter
        .installed
        .map_or(start, |installed| start.max(installed));
    let end = meter.removed.map_or(end, |removed| end.min(removed));
    if start >= end {
        return Ok((0, Vec::new()));
    }
    let mut own: Vec<&Reading> = readings.iter().filter(|r| r.meter_id == meter.id).collect();
    own.sort_by_key(|r| r.date);
    let mut notes = Vec::new();
    let first = meter_value(&own, start, &mut notes)?;
    let last = meter_value(&own, end, &mut notes)?;
    if last < first {
        return Err(format!(
            "Der Stand am {end} ist kleiner als am {start}. Wurde der Zähler getauscht? Dann \
             den alten mit „ausgebaut am“ beenden und den neuen als eigenen Zähler anlegen."
        ));
    }
    Ok((last - first, notes))
}

/// Stand am Ende des Tages: abgelesen, sonst zwischen zwei Ablesungen geschätzt und auf ganze
/// Einheiten gerundet, sonst eine Ablesung höchstens `TOLERANCE_DAYS` daneben. Stände, die die
/// Zählerverwaltung zu Stichtagen geschätzt hat, zählen nur, wo Ablesungen davor und danach
/// fehlen, und dann ebenfalls auf ganze Einheiten gerundet. So hängt das Ergebnis nicht davon
/// ab, zu welchen Stichtagen geschätzt wurde.
fn meter_value(readings: &[&Reading], date: Date, notes: &mut Vec<String>) -> Result<i64, String> {
    let real: Vec<&Reading> = readings.iter().copied().filter(|r| !r.estimated).collect();
    if let Some(reading) = real.iter().find(|r| r.date == date) {
        return Ok(reading.value);
    }
    let before = real.iter().rev().find(|r| r.date < date);
    let after = real.iter().find(|r| r.date > date);
    if let (Some(before), Some(after)) = (before, after) {
        return Ok(interpolate(before, after, date));
    }
    if let Some(reading) = readings.iter().find(|r| r.date == date) {
        return Ok(round_div(i128::from(reading.value), 100) * 100);
    }
    let before = readings.iter().rev().find(|r| r.date < date);
    let after = readings.iter().find(|r| r.date > date);
    match (before, after) {
        (Some(before), Some(after)) => Ok(interpolate(before, after, date)),
        (Some(near), None) | (None, Some(near))
            if near.date.days_until(date).abs() <= TOLERANCE_DAYS =>
        {
            notes.push(format!(
                "Stand für den {date} von der Ablesung am {} übernommen.",
                near.date
            ));
            Ok(near.value)
        }
        (Some(before), None) => Err(format!(
            "Es fehlt ein Stand am oder nach dem {date} (letzte Ablesung {}).",
            before.date
        )),
        (None, Some(after)) => Err(format!(
            "Es fehlt ein Stand am oder vor dem {date} (erste Ablesung {}).",
            after.date
        )),
        (None, None) => Err("Es gibt noch keine Ablesung.".into()),
    }
}

/// Linear zwischen zwei Ständen, auf ganze Einheiten gerundet
fn interpolate(before: &Reading, after: &Reading, date: Date) -> i64 {
    let span = i128::from(before.date.days_until(after.date));
    let elapsed = i128::from(before.date.days_until(date));
    let value = i128::from(before.value) * span + i128::from(after.value - before.value) * elapsed;
    round_div(value, span * 100) * 100
}

/// Vorschlag für die neue monatliche Vorauszahlung nach einer Nachzahlung über der Schwelle:
/// bisherige Vorauszahlung plus ein Zwölftel der Nachzahlung, abgerundet auf `step`. Auch bei
/// einem Mietverhältnis, das erst im Zeitraum begann, wird durch zwölf geteilt.
pub fn suggestion(part: &Part, current: i64, threshold: i64, step: i64) -> Option<i64> {
    let back = -part.balance;
    if back <= threshold || part.prepayments.months() == 0 {
        return None;
    }
    let step = step.max(1);
    let increase = back / 12 / step * step;
    (increase > 0).then_some(current + increase)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    /// Datum aus der Seriennummer einer Tabellenkalkulation
    fn x(serial: i64) -> Date {
        d("1970-01-01").add_days(serial - 25_569)
    }

    fn cents(text: &str) -> i64 {
        crate::format::parse_amount(text, true).unwrap().unwrap()
    }

    fn contract(
        id: i32,
        unit_id: i32,
        start: &str,
        end: Option<&str>,
        prepayments: &[(&str, i64)],
    ) -> Contract {
        Contract {
            id,
            tenant: format!("Mieter {id}"),
            unit_id,
            start: d(start),
            end: end.map(d),
            amounts: prepayments
                .iter()
                .map(|(from, prepayment)| Amount {
                    from: d(from),
                    prepayment: *prepayment,
                })
                .collect(),
        }
    }

    fn position(id: i32, name: &str, key: Key) -> Position {
        Position {
            id,
            name: name.into(),
            key,
            meter_kind: if key == Key::Consumption {
                "Wasser".into()
            } else {
                String::new()
            },
        }
    }

    /// Die Betriebskostenabrechnung 06/2025 bis 05/2026 aus der bisherigen Tabelle
    #[test]
    fn prorates_and_finds_gaps() {
        let period = (d("2025-06-01"), d("2026-05-31"));
        assert_eq!(
            prorate(36_500, (d("2025-01-01"), d("2025-12-31")), period),
            (214, 21_400)
        );
        let services = [
            (d("2025-01-01"), d("2025-12-31")),
            (d("2025-10-01"), d("2026-03-31")),
        ];
        assert_eq!(covered_days(&services, period), 304);
    }

    #[test]
    fn reproduces_the_spreadsheet() {
        let units = vec![
            Unit {
                id: 1,
                name: "WE1 - EG".into(),
                area: Some(9096),
            },
            Unit {
                id: 2,
                name: "WE2 - OG".into(),
                area: Some(9096),
            },
            Unit {
                id: 3,
                name: "WE3 - DG".into(),
                area: Some(8155),
            },
        ];
        let contracts = vec![
            contract(10, 2, "2000-01-01", None, &[("2000-01-01", 24_720)]),
            contract(
                11,
                1,
                "2024-08-01",
                None,
                &[("2024-08-01", 20_000), ("2025-08-01", 23_000)],
            ),
            contract(
                12,
                3,
                "2024-11-01",
                None,
                &[("2024-11-01", 20_000), ("2025-08-01", 22_000)],
            ),
        ];
        let positions = vec![
            position(1, "Heizungskosten", Key::Direct),
            position(2, "Wasser", Key::Consumption),
            position(3, "Schmutzwasser", Key::Consumption),
            position(4, "Niederschlagwasser", Key::Area),
            position(5, "Abfallgebühren", Key::Area),
            position(6, "Versicherung", Key::Area),
            position(7, "Straßenreinigung", Key::Area),
            position(8, "Strom allgemein", Key::Area),
            position(9, "Grundsteuer", Key::Area),
        ];
        // Ausgaben: (von, bis, [Grundsteuer, Schmutzwasser, Niederschlag, Abfall, Straße, Versicherung])
        let rows: [(i64, i64, [&str; 6]); 17] = [
            (45444, 45528, ["", "", "", "", "", "395,69"]),
            (45495, 45860, ["", "", "", "", "", "38,96"]),
            (45529, 45895, ["", "", "", "", "", "1341,32"]),
            (
                45383,
                45473,
                ["208,89", "198,95", "47,03", "125,8", "9,53", ""],
            ),
            (
                45474,
                45565,
                ["208,89", "198,95", "47,03", "125,8", "9,53", ""],
            ),
            (
                45566,
                45657,
                ["208,9", "198,95", "47,03", "30,92", "9,53", ""],
            ),
            (45566, 45657, ["", "", "", "23,72", "", ""]),
            (
                45658,
                45747,
                ["218,93", "229,39", "58,58", "115,38", "11,89", ""],
            ),
            (
                45748,
                45838,
                ["218,93", "229,39", "58,58", "115,38", "11,89", ""],
            ),
            (
                45839,
                45930,
                ["218,93", "229,39", "58,58", "115,38", "11,89", ""],
            ),
            (
                45931,
                46022,
                ["218,93", "229,41", "58,61", "115,38", "11,89", ""],
            ),
            (
                46023,
                46112,
                ["218,93", "242,77", "62,35", "115,38", "13,19", ""],
            ),
            (
                46113,
                46203,
                ["218,93", "242,77", "62,35", "115,38", "13,19", ""],
            ),
            (
                46204,
                46295,
                ["218,93", "242,77", "62,35", "115,38", "13,19", ""],
            ),
            (
                46296,
                46387,
                ["218,93", "242,79", "62,35", "115,38", "13,19", ""],
            ),
            (45860, 46225, ["", "", "", "", "", "47,1"]),
            (45894, 46260, ["", "", "", "", "", "1574,87"]),
        ];
        let columns = [9, 3, 4, 5, 7, 6];
        let mut costs = Vec::new();
        for (from, to, values) in rows {
            for (value, position_id) in values.iter().zip(columns) {
                if !value.is_empty() {
                    costs.push(Cost {
                        id: i32::try_from(costs.len()).unwrap(),
                        position_id,
                        micro: i128::from(cents(value)) * MICRO,
                        from: x(from),
                        to: x(to),
                    });
                }
            }
        }
        // Wasser (237 * 2,11 + 156,6) * 1,07 und Strom 106,39 + 0,3536 * 186 für den Zeitraum
        for (position_id, amount) in [(2, 70_264), (8, 17_216)] {
            costs.push(Cost {
                id: 100 + position_id,
                position_id,
                micro: i128::from(amount) * MICRO,
                from: x(45809),
                to: x(46173),
            });
        }
        let mut meters = Vec::new();
        let mut readings = Vec::new();
        type Values<'a> = &'a [(i64, &'a str, &'a str)];
        let raw: [(i32, Values); 3] = [
            (
                1,
                &[
                    (45444, "3502", "263"),
                    (45504, "3502", "263"),
                    (45505, "3502", "263"),
                    (45822, "3573", "275"),
                    (46173, "3650", "287"),
                ],
            ),
            (
                2,
                &[
                    (45444, "389", "399"),
                    (45822, "447,59", "401"),
                    (46173, "502,76", "403"),
                ],
            ),
            (
                3,
                &[
                    (45444, "3629", "329"),
                    (45504, "3653", "335"),
                    (45580, "3653", "335"),
                    (45822, "3727", "338"),
                    (46173, "3805", "340"),
                ],
            ),
        ];
        for (unit_id, values) in raw {
            for (offset, name) in [(0, "Bad"), (1, "Waschmaschine")] {
                let id = unit_id * 10 + offset;
                meters.push(Meter {
                    id,
                    unit_id: Some(unit_id),
                    kind: "Wasser".into(),
                    name: name.into(),
                    installed: None,
                    removed: None,
                });
                for (serial, bath, washer) in values {
                    let value = if offset == 0 { bath } else { washer };
                    readings.push(Reading {
                        meter_id: id,
                        date: x(*serial),
                        value: cents(value),
                        estimated: false,
                    });
                }
            }
        }
        let direct = BTreeMap::from([((10, 1), 141_485), ((11, 1), 43_836), ((12, 1), 52_932)]);
        let input = Input {
            from: x(45809),
            to: x(46173),
            units: &units,
            contracts: &contracts,
            positions: &positions,
            costs: &costs,
            meters: &meters,
            readings: &readings,
            direct: &direct,
            vacancy_direct: &BTreeMap::new(),
            prepayment_override: &BTreeMap::new(),
        };
        let outcome = calculate(&input);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.days, 365);
        let totals: Vec<i64> = outcome.totals.iter().map(|t| t.billed()).collect();
        assert_eq!(
            totals,
            [
                238_253, 70_264, 93_993, 24_065, 46_152, 156_545, 4_973, 17_216, 87_572
            ]
        );
        assert_eq!(outcome.total(2).unwrap().quantity, Some(23_676));
        assert_eq!(outcome.total(4).unwrap().quantity, Some(26_347));

        let upper = outcome.part(10).unwrap();
        assert_eq!(upper.line(2).unwrap().quantity, Some(5_976));
        assert_eq!(upper.line(2).unwrap().share, 17_735);
        assert_eq!(upper.cost, 299_125);
        assert_eq!(upper.prepayments.parts, [(12, 24_720)]);
        assert_eq!(upper.balance, -2_485);

        let ground = outcome.part(11).unwrap();
        assert_eq!(ground.cost, 224_537);
        assert_eq!(ground.prepayments.parts, [(2, 20_000), (10, 23_000)]);
        assert_eq!(ground.balance, 45_463);

        let flat_share = outcome.part(12).unwrap();
        assert_eq!(flat_share.line(3).unwrap().quantity, Some(8_400));
        assert_eq!(flat_share.cost, 215_371);
        assert_eq!(flat_share.balance, 44_629);
        assert_eq!(outcome.parts.len(), 3);
        assert_eq!(suggestion(upper, 24_720, 12_000, 500), None);
    }

    /// Die Betriebskostenabrechnung 06/2024 bis 05/2025 aus der bisherigen Tabelle: Mieter B ab
    /// Beginn des Zeitraums, obwohl die Eingangskontrolle erst ab 08/2024 läuft, Mieter A bis
    /// 31.07.2024 im DG (nur in dieser Abrechnung), die WG ab 15.10.2024, Heizkosten auch für
    /// den Leerstand und Belege, die als Rechnung nicht auf Cent aufgehen.
    #[test]
    fn reproduces_the_spreadsheet_with_tenancies_of_the_statement() {
        let units = vec![
            Unit {
                id: 1,
                name: "WE1 - EG".into(),
                area: Some(9096),
            },
            Unit {
                id: 2,
                name: "WE2 - OG".into(),
                area: Some(9096),
            },
            Unit {
                id: 3,
                name: "WE3 - DG".into(),
                area: Some(8155),
            },
        ];
        let contracts = vec![
            // Mietzeiten der Abrechnung statt 08/2024 und 10/2024 aus der Eingangskontrolle
            contract(10, 2, "2024-06-01", None, &[("2024-08-01", 24_720)]),
            contract(11, 1, "2024-08-01", None, &[("2024-08-01", 20_000)]),
            contract(
                12,
                3,
                "2024-10-15",
                None,
                &[("2024-10-01", 10_000), ("2024-11-01", 20_000)],
            ),
            contract(-1, 3, "2007-01-01", Some("2024-07-31"), &[]),
        ];
        let positions = vec![
            position(1, "Heizungskosten", Key::Direct),
            position(2, "Wasser", Key::Consumption),
            position(3, "Schmutzwasser", Key::Consumption),
            position(4, "Niederschlagwasser", Key::Area),
            position(5, "Abfallgebühren", Key::Area),
            position(6, "Versicherung", Key::Area),
            position(7, "Straßenreinigung", Key::Area),
            position(8, "Strom allgemein", Key::Area),
            position(9, "Grundsteuer", Key::Area),
        ];
        let micro = |text: &str| crate::formula::evaluate_micro(text).unwrap().unwrap();
        // (von, bis, Position, Betrag oder Rechnung)
        let rows: [(i64, i64, i32, &str); 34] = [
            (45444, 45528, 6, "1699,13*85/365"),
            (45495, 45860, 6, "42,83/365*332"),
            (45529, 45895, 6, "1341,32"),
            (45383, 45473, 9, "208,89"),
            (45383, 45473, 3, "198,95"),
            (45383, 45473, 4, "47,03"),
            (45383, 45473, 5, "125,8"),
            (45383, 45473, 7, "9,53"),
            (45474, 45565, 9, "208,89"),
            (45474, 45565, 3, "198,95"),
            (45474, 45565, 4, "47,03"),
            (45474, 45565, 5, "125,8"),
            (45474, 45565, 7, "9,53"),
            (45566, 45657, 9, "208,9"),
            (45566, 45657, 3, "198,95"),
            (45566, 45657, 4, "47,03"),
            (45566, 45657, 5, "30,92"),
            (45566, 45657, 7, "9,53"),
            (45566, 45657, 5, "23,72"),
            (45658, 45747, 9, "218,93"),
            (45658, 45747, 3, "229,39"),
            (45658, 45747, 4, "58,58"),
            (45658, 45747, 5, "115,38"),
            (45658, 45747, 7, "11,89"),
            (45748, 45838, 9, "218,93"),
            (45748, 45838, 3, "229,39"),
            (45748, 45838, 4, "58,58"),
            (45748, 45838, 5, "115,38"),
            (45748, 45838, 7, "11,89"),
            (45444, 45808, 2, "(240*2,11+156,6)*1,07"),
            (45444, 45808, 8, "(89,4+0,3536*129)*1,19"),
            // Schon die nächste Abrechnung
            (45839, 45930, 9, "218,93"),
            (45839, 45930, 3, "229,39"),
            (45809, 46173, 2, "702,64"),
        ];
        let costs: Vec<Cost> = rows
            .iter()
            .enumerate()
            .map(|(id, (from, to, position_id, amount))| Cost {
                id: i32::try_from(id).unwrap(),
                position_id: *position_id,
                micro: micro(amount),
                from: x(*from),
                to: x(*to),
            })
            .collect();
        let mut meters = Vec::new();
        let mut readings = Vec::new();
        type Values<'a> = &'a [(i64, &'a str, &'a str)];
        let raw: [(i32, Values); 3] = [
            (
                1,
                &[
                    (45444, "3502", "263"),
                    (45504, "3502", "263"),
                    (45505, "3502", "263"),
                    (45822, "3573", "275"),
                ],
            ),
            (2, &[(45444, "389", "399"), (45822, "447,59", "401")]),
            (
                3,
                &[
                    (45444, "3629", "329"),
                    (45504, "3653", "335"),
                    (45580, "3653", "335"),
                    (45822, "3727", "338"),
                ],
            ),
        ];
        for (unit_id, values) in raw {
            for (offset, name) in [(0, "Bad"), (1, "Waschmaschine")] {
                let id = unit_id * 10 + offset;
                meters.push(Meter {
                    id,
                    unit_id: Some(unit_id),
                    kind: "Wasser".into(),
                    name: name.into(),
                    installed: None,
                    removed: None,
                });
                for (serial, bath, washer) in values {
                    let value = if offset == 0 { bath } else { washer };
                    readings.push(Reading {
                        meter_id: id,
                        date: x(*serial),
                        value: cents(value),
                        estimated: false,
                    });
                }
            }
        }
        // Von der Zählerverwaltung geschätzt: zählt nicht, wo Ablesungen davor und danach liegen
        readings.push(Reading {
            meter_id: 20,
            date: x(45808),
            value: 44_542,
            estimated: true,
        });
        let direct = BTreeMap::from([
            ((10, 1), 156_245),
            ((-1, 1), 5_681),
            ((11, 1), 53_364),
            ((12, 1), 67_423),
        ]);
        let vacancy_direct = BTreeMap::from([((1, x(45444), 1), 4_129), ((3, x(45505), 1), 6_312)]);
        let prepayment_override = BTreeMap::from([(10, 296_640), (-1, 37_000)]);
        let input = Input {
            from: x(45444),
            to: x(45808),
            units: &units,
            contracts: &contracts,
            positions: &positions,
            costs: &costs,
            meters: &meters,
            readings: &readings,
            direct: &direct,
            vacancy_direct: &vacancy_direct,
            prepayment_override: &prepayment_override,
        };
        let outcome = calculate(&input);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.days, 365);
        let totals: Vec<i64> = outcome.totals.iter().map(|t| t.billed()).collect();
        assert_eq!(
            totals,
            [
                293_154, 70_941, 84_664, 20_741, 41_464, 145_246, 4_206, 16_067, 85_234
            ]
        );
        assert_eq!(outcome.total(2).unwrap().quantity, Some(24_000));
        // (Mietverhältnis, Einheit, von, Kosten, Ergebnis) wie in der Tabelle
        let expected: [(Option<i32>, i32, i64, i64, i64); 6] = [
            (Some(10), 2, 45444, 301_895, -5_255),
            (Some(-1), 3, 45444, 41_321, -4_321),
            (None, 1, 45444, 22_186, 0),
            (Some(11), 1, 45505, 194_572, 5_428),
            (None, 3, 45505, 26_217, 0),
            (Some(12), 3, 45580, 175_528, -25_528),
        ];
        for (contract_id, unit_id, from, cost, balance) in expected {
            let part = outcome
                .parts
                .iter()
                .find(|p| p.unit_id == unit_id && p.from == x(from))
                .unwrap();
            assert_eq!(part.contract_id, contract_id);
            assert_eq!((part.cost, part.balance), (cost, balance), "{part:?}");
        }
        assert_eq!(outcome.parts.len(), 6);
        let flat_share = outcome.part(12).unwrap();
        assert_eq!(flat_share.prepayments.parts, [(1, 10_000), (7, 20_000)]);
        assert_eq!(flat_share.line(2).unwrap().quantity, Some(7_300));
    }

    #[test]
    fn splits_by_time_and_leaves_vacancy_to_the_landlord() {
        let units = vec![
            Unit {
                id: 1,
                name: "EG".into(),
                area: Some(6000),
            },
            Unit {
                id: 2,
                name: "OG".into(),
                area: Some(4000),
            },
        ];
        let contracts = vec![
            contract(
                1,
                1,
                "2020-01-01",
                Some("2026-03-31"),
                &[("2020-01-01", 10_000)],
            ),
            contract(2, 1, "2026-06-01", None, &[("2026-06-01", 12_000)]),
            contract(
                3,
                2,
                "2020-01-01",
                None,
                &[("2020-01-01", 8_000), ("2026-07-01", 9_000)],
            ),
        ];
        let positions = vec![
            position(1, "Grundsteuer", Key::Area),
            position(2, "Müll", Key::Units),
        ];
        let costs = vec![
            Cost {
                id: 1,
                position_id: 1,
                micro: 36_500 * MICRO,
                from: d("2026-01-01"),
                to: d("2026-12-31"),
            },
            Cost {
                id: 2,
                position_id: 2,
                micro: 73_000 * MICRO,
                from: d("2026-01-01"),
                to: d("2026-12-31"),
            },
        ];
        let input = Input {
            from: d("2026-01-01"),
            to: d("2026-12-31"),
            units: &units,
            contracts: &contracts,
            positions: &positions,
            costs: &costs,
            meters: &[],
            readings: &[],
            direct: &BTreeMap::new(),
            vacancy_direct: &BTreeMap::new(),
            prepayment_override: &BTreeMap::from([(3, 100_000)]),
        };
        let outcome = calculate(&input);
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let first = outcome.part(1).unwrap();
        assert_eq!(
            (first.from, first.to, first.days),
            (d("2026-01-01"), d("2026-03-31"), 90)
        );
        // 365 € * 60 % * 90/365 = 54 €, Müll 730 € / 2 * 90/365 = 90 €
        assert_eq!(first.line(1).unwrap().share, 5_400);
        assert_eq!(first.line(2).unwrap().share, 9_000);
        assert_eq!(first.prepayments.parts, [(3, 10_000)]);
        assert_eq!(first.balance, 30_000 - 14_400);
        let vacancy = outcome
            .parts
            .iter()
            .find(|p| p.contract_id.is_none())
            .unwrap();
        assert_eq!(
            (vacancy.from, vacancy.to, vacancy.days),
            (d("2026-04-01"), d("2026-05-31"), 61)
        );
        let second = outcome.part(2).unwrap();
        assert_eq!(second.days, 214);
        let total = outcome.total(1).unwrap();
        assert_eq!(total.tenants + total.vacancy, 36_500);
        assert_eq!(outcome.distributed(), 36_500 + 73_000);
        let upper = outcome.part(3).unwrap();
        assert_eq!(upper.prepayments.parts, [(6, 8_000), (6, 9_000)]);
        assert!(upper.prepayments.overridden);
        assert_eq!(upper.prepayments.total, 100_000);
        // Nur 3 Monate Mietzeit, geteilt wird trotzdem durch 12: 417,41 € / 12 = 34,78 €,
        // auf 5 € abgerundet 30 €
        let mut short = first.clone();
        short.balance = -41_741;
        assert_eq!(suggestion(&short, 20_000, 12_000, 500), Some(23_000));
        assert_eq!(suggestion(&short, 20_000, 41_741, 500), None);
        // 54 € / 12 = 4,50 €: weniger als eine Stufe, kein Vorschlag
        short.balance = -5_400;
        assert_eq!(suggestion(&short, 10_000, 5_000, 500), None);
    }

    #[test]
    fn reports_what_is_missing() {
        let units = vec![
            Unit {
                id: 1,
                name: "EG".into(),
                area: None,
            },
            Unit {
                id: 2,
                name: "OG".into(),
                area: Some(5000),
            },
        ];
        let contracts = vec![
            contract(1, 1, "2020-01-01", None, &[]),
            contract(2, 1, "2026-06-01", None, &[]),
            contract(3, 2, "2020-01-01", None, &[]),
        ];
        let positions = vec![
            position(1, "Grundsteuer", Key::Area),
            position(2, "Wasser", Key::Consumption),
            position(3, "Heizung", Key::Direct),
        ];
        let meters = vec![Meter {
            id: 1,
            unit_id: Some(2),
            kind: "Wasser".into(),
            name: "Bad".into(),
            installed: None,
            removed: None,
        }];
        let readings = vec![
            Reading {
                meter_id: 1,
                date: d("2026-01-03"),
                value: 10_000,
                estimated: false,
            },
            Reading {
                meter_id: 1,
                date: d("2026-11-30"),
                value: 20_000,
                estimated: false,
            },
        ];
        let input = Input {
            from: d("2026-01-01"),
            to: d("2026-12-31"),
            units: &units,
            contracts: &contracts,
            positions: &positions,
            costs: &[],
            meters: &meters,
            readings: &readings,
            direct: &BTreeMap::from([((3, 3), 50_000)]),
            vacancy_direct: &BTreeMap::new(),
            prepayment_override: &BTreeMap::new(),
        };
        let outcome = calculate(&input);
        let errors = outcome.errors.join("\n");
        assert!(errors.contains("EG: Die Wohnfläche fehlt"), "{errors}");
        assert!(errors.contains("überschneiden sich"), "{errors}");
        assert!(
            errors.contains("EG: Es gibt keinen Zähler der Art Wasser"),
            "{errors}"
        );
        assert!(
            errors.contains("Es fehlt ein Stand am oder nach dem 31.12.2026"),
            "{errors}"
        );
        assert_eq!(
            outcome.part(1).unwrap().errors,
            ["Der Betrag für Heizung fehlt."]
        );
        assert!(outcome.part(3).unwrap().errors.is_empty());
        assert_eq!(outcome.part(3).unwrap().line(3).unwrap().share, 50_000);

        // Mit Stand zum Jahresende: der Stand vom 03.01. gilt für den 31.12. davor
        let mut readings = readings.clone();
        readings.push(Reading {
            meter_id: 1,
            date: d("2026-12-31"),
            value: 21_000,
            estimated: false,
        });
        let outcome = calculate(&Input {
            readings: &readings,
            ..input
        });
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("31.12.2025 von der Ablesung am 03.01.2026")),
            "{:?}",
            outcome.warnings
        );
        assert!(!outcome.errors.join("\n").contains("Es fehlt ein Stand"));
    }

    #[test]
    fn estimates_meter_values_and_handles_replacement() {
        let old = Meter {
            id: 1,
            unit_id: Some(1),
            kind: "Wasser".into(),
            name: "Bad".into(),
            installed: None,
            removed: Some(d("2026-04-30")),
        };
        let new = Meter {
            id: 2,
            unit_id: Some(1),
            kind: "Wasser".into(),
            name: "Bad neu".into(),
            installed: Some(d("2026-04-30")),
            removed: None,
        };
        let readings = vec![
            Reading {
                meter_id: 1,
                date: d("2025-12-31"),
                value: 100_000,
                estimated: false,
            },
            Reading {
                meter_id: 1,
                date: d("2026-04-30"),
                value: 104_000,
                estimated: false,
            },
            Reading {
                meter_id: 2,
                date: d("2026-04-30"),
                value: 0,
                estimated: false,
            },
            Reading {
                meter_id: 2,
                date: d("2027-01-10"),
                value: 9_000,
                estimated: false,
            },
        ];
        // Bis 31.12.: 0 + 90 * 245/255 = 86,47 → geschätzt 86
        let (old_use, _) =
            meter_consumption(&old, &readings, d("2025-12-31"), d("2026-12-31")).unwrap();
        let (new_use, _) =
            meter_consumption(&new, &readings, d("2025-12-31"), d("2026-12-31")).unwrap();
        assert_eq!(old_use, 4_000);
        assert_eq!(new_use, 8_600);
        let (before, _) =
            meter_consumption(&new, &readings, d("2025-12-31"), d("2026-03-31")).unwrap();
        assert_eq!(before, 0);
        assert_eq!(round_div(-5, 2), -3);
        assert_eq!(round_div(5, 2), 3);
        assert_eq!(round_div(4, 3), 1);
    }

    /// Wer auszieht, zahlt bis zum letzten Tag der Mietzeit. Den Rest und eine Einheit ganz ohne
    /// Mietverhältnis trägt der Vermieter.
    #[test]
    fn charges_the_landlord_for_empty_units() {
        let unit = |id: i32, area: i64| Unit {
            id,
            name: format!("Whg {id}"),
            area: Some(area),
        };
        let units = [unit(1, 6000), unit(2, 4000)];
        let contracts = [contract(
            1,
            1,
            "2020-01-01",
            Some("2026-03-31"),
            &[("2020-01-01", 10_000)],
        )];
        let positions = [
            position(1, "Grundsteuer", Key::Area),
            position(2, "Heizung", Key::Direct),
        ];
        let costs = [Cost {
            id: 1,
            position_id: 1,
            micro: 36_500 * MICRO,
            from: d("2026-01-01"),
            to: d("2026-12-31"),
        }];
        let outcome = calculate(&Input {
            from: d("2026-01-01"),
            to: d("2026-12-31"),
            units: &units,
            contracts: &contracts,
            positions: &positions,
            costs: &costs,
            meters: &[],
            readings: &[],
            direct: &BTreeMap::from([((1, 2), 5_000)]),
            vacancy_direct: &BTreeMap::from([((1, d("2026-04-01"), 2), 1_234)]),
            prepayment_override: &BTreeMap::new(),
        });
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        let parts: Vec<_> = outcome
            .parts
            .iter()
            .map(|p| (p.unit_id, p.contract_id, p.from, p.to, p.cost, p.balance))
            .collect();
        // Whg 1 trägt 60 % von 365 €: 219 €, davon 90 von 365 Tagen 54 €
        assert_eq!(
            parts,
            [
                (1, Some(1), d("2026-01-01"), d("2026-03-31"), 10_400, 19_600),
                (1, None, d("2026-04-01"), d("2026-12-31"), 17_734, 0),
                (2, None, d("2026-01-01"), d("2026-12-31"), 14_600, 0),
            ]
        );
        let total = outcome.total(1).unwrap();
        assert_eq!((total.tenants, total.vacancy), (5_400, 31_100));
        assert_eq!(outcome.total(2).unwrap().billed(), 6_234);
    }

    #[test]
    fn explains_unusable_meter_readings() {
        let meter = Meter {
            id: 1,
            unit_id: Some(1),
            kind: "Wasser".into(),
            name: "Bad".into(),
            installed: None,
            removed: None,
        };
        let used = |meter: &Meter, values: &[(&str, i64, bool)]| {
            let readings: Vec<Reading> = values
                .iter()
                .map(|(date, value, estimated)| Reading {
                    meter_id: 1,
                    date: d(date),
                    value: *value,
                    estimated: *estimated,
                })
                .collect();
            meter_consumption(meter, &readings, d("2025-12-31"), d("2026-12-31"))
        };
        assert_eq!(
            used(&meter, &[]).unwrap_err(),
            "Es gibt noch keine Ablesung."
        );
        let late = [("2026-06-01", 100, false), ("2026-12-31", 900, false)];
        assert_eq!(
            used(&meter, &late).unwrap_err(),
            "Es fehlt ein Stand am oder vor dem 31.12.2025 (erste Ablesung 01.06.2026)."
        );
        let falling = [("2025-12-31", 90_000, false), ("2026-12-31", 500, false)];
        let error = used(&meter, &falling).unwrap_err();
        assert!(error.contains("Wurde der Zähler getauscht?"), "{error}");
        // Nur geschätzt: auf ganze Einheiten gerundet
        let estimated = [("2025-12-31", 10_049, true), ("2026-12-31", 12_050, true)];
        assert_eq!(used(&meter, &estimated), Ok((2_100, Vec::new())));
        // Schon vor dem Zeitraum ausgebaut: kein Verbrauch, auch ohne Stände
        let mut removed = meter;
        removed.removed = Some(d("2025-10-31"));
        assert_eq!(used(&removed, &[]), Ok((0, Vec::new())));
    }

    #[test]
    fn asks_for_the_kind_of_meter() {
        let units = [Unit {
            id: 1,
            name: "EG".into(),
            area: None,
        }];
        let mut water = position(1, "Wasser", Key::Consumption);
        water.meter_kind.clear();
        let outcome = calculate(&Input {
            from: d("2026-01-01"),
            to: d("2026-12-31"),
            units: &units,
            contracts: &[],
            positions: &[water],
            costs: &[],
            meters: &[],
            readings: &[],
            direct: &BTreeMap::new(),
            vacancy_direct: &BTreeMap::new(),
            prepayment_override: &BTreeMap::new(),
        });
        assert_eq!(outcome.errors.len(), 1, "{:?}", outcome.errors);
        assert!(outcome.errors[0].contains("hat keine Zählerart"));
    }
}
