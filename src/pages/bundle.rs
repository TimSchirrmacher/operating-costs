//! Eine ganze Abrechnung als Datei importieren und exportieren (Format in `crate::bundle`).
//!
//! Der Import legt fehlende Kostenpositionen an, ergänzt Belege, Zähler und Stände, legt die
//! Abrechnung mit ihren Mietzeiten an und trägt Empfänger, Einzelbeträge und abweichende
//! Vorauszahlungen in die Schreiben ein. Bei einem Fehler speichert er nichts.

use std::collections::BTreeMap;

use axum::{
    extract::{Multipart, Path, State},
    http::header,
    response::IntoResponse,
};
use tokio_postgres::GenericClient;

use super::{BASE, optional_date, parse_date, shares, statements::sync_letters};
use crate::{
    bundle::{self, Bundle, same, share_a_name},
    calc::Key,
    date::Date,
    exchange::{Outcome, counts, upload},
    format::{parse_amount, parse_reading},
    formula, labor,
    model::{
        self, Component, Content, ContractRow, Installment, MeterRow, PositionRow, Property,
        Statement, UnitRow,
    },
    period::Billing,
    statement::View,
    store::slug,
    web::{AppError, PageResult, Shared},
};

const TITLE: &str = "Abrechnung importieren";

pub async fn import(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    multipart: Multipart,
) -> PageResult {
    let mut outcome = Outcome::default();
    let back = format!("{BASE}/");
    let bundle = match upload(multipart).await.and_then(|b| bundle::parse(&b)) {
        Ok(bundle) => bundle,
        Err(message) => {
            outcome.errors.push(message);
            return outcome.render("nebenkosten", TITLE, &back);
        }
    };
    let mut db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let tx = db.transaction().await?;
    let statement_id = run(&state, &*tx, &property, &bundle, &mut outcome).await?;
    match statement_id {
        Some(id) if outcome.is_ok() => {
            tx.commit().await?;
            outcome.render("nebenkosten", TITLE, &format!("{BASE}/abrechnungen/{id}"))
        }
        // Ohne commit verwirft die Transaktion alles
        _ => outcome.render("nebenkosten", TITLE, &back),
    }
}

struct Error<'a>(&'a mut Outcome);

impl Error<'_> {
    fn push(&mut self, place: &str, message: impl std::fmt::Display) {
        self.0.errors.push(format!("{place}: {message}"));
    }
}

/// Der eigentliche Import in einer Transaktion. Gibt die neue Abrechnung zurück, wenn bis zum
/// Anlegen kein Fehler auftrat.
async fn run(
    state: &Shared,
    db: &impl GenericClient,
    property: &Property,
    bundle: &Bundle,
    outcome: &mut Outcome,
) -> Result<Option<i32>, AppError> {
    let mut errors = Error(outcome);
    if !bundle.objekt.trim().is_empty()
        && !same(&bundle.objekt, &property.name)
        && !same(&bundle.objekt, &property.street)
    {
        errors.push(
            "objekt",
            format!(
                "Die Datei gehört zu „{}“, importiert wird in „{}“.",
                bundle.objekt.trim(),
                property.name
            ),
        );
        return Ok(None);
    }
    let units = model::units(db, property.id).await?;

    // Zeitraum, Datum und Einheiten
    let from = parse_date(&bundle.von, "von")
        .map_err(|e| errors.push("Zeitraum", e))
        .ok();
    let to = parse_date(&bundle.bis, "bis")
        .map_err(|e| errors.push("Zeitraum", e))
        .ok();
    let letter_date = if bundle.datum.trim().is_empty() {
        Some(model::today(db).await?)
    } else {
        parse_date(&bundle.datum, "datum")
            .map_err(|e| errors.push("Datum der Schreiben", e))
            .ok()
    };
    let (Some(from), Some(to), Some(letter_date)) = (from, to, letter_date) else {
        return Ok(None);
    };
    if from.day != 1 {
        errors.push("Zeitraum", "Die Abrechnung beginnt an einem Monatsersten.");
    }
    if to < from || from.months_until(to.add_days(1)) > 12 {
        errors.push(
            "Zeitraum",
            "Der Zeitraum endet vor seinem Anfang oder ist länger als zwölf Monate.",
        );
    }
    if letter_date <= to {
        errors.push(
            "Datum der Schreiben",
            "Die Schreiben können erst nach dem Ende des Zeitraums datiert sein.",
        );
    }
    let mut unit_ids = Vec::new();
    for name in &bundle.einheiten {
        match find_unit(&units, name) {
            Some(unit) => unit_ids.push(unit.id),
            None => errors.push(
                "einheiten",
                format!("Einheit „{name}“ gibt es im Objekt nicht."),
            ),
        }
    }
    if bundle.einheiten.is_empty() {
        errors.push("einheiten", "Bitte die Einheiten der Abrechnung angeben.");
    }
    let settings = bundle::settings(&bundle.einstellungen)
        .map_err(|e| errors.push("einstellungen", e))
        .ok();
    let exists = db
        .query_opt(
            "SELECT id FROM operating_costs.statements
             WHERE property_id = $1 AND period_from = $2::text::date",
            &[&property.id, &from.iso()],
        )
        .await?;
    if exists.is_some() {
        errors.push(
            "Zeitraum",
            format!(
                "Für {} gibt es schon eine Abrechnung ab {from}. Zum erneuten Import bitte \
                 zuerst diese löschen (Einstellungen der Abrechnung, ganz unten); Belege und \
                 Stände, die es schon gibt, werden übersprungen.",
                property.name
            ),
        );
    }
    let Some(settings) = settings else {
        return Ok(None);
    };
    if !errors.0.is_ok() {
        return Ok(None);
    }

    let positions = import_positions(db, property.id, bundle, &mut errors).await?;
    import_costs(db, property.id, bundle, &positions, &mut errors).await?;
    import_notices(db, property.id, bundle, &positions, &mut errors).await?;
    let note = format!("Import Abrechnung {} – {}", from, to);
    import_meters(db, property.id, &units, bundle, &note, &mut errors).await?;
    if !errors.0.is_ok() {
        return Ok(None);
    }

    // Abschnitte aus der Datei: Leerstand mit Einzelbeträgen, Mietverhältnisse
    let mut vacancy: model::VacancyDirect = BTreeMap::new();
    let mut sections: Vec<(usize, i32, Date, Date)> = Vec::new();
    for (index, tenancy) in bundle.mietverhaeltnisse.iter().enumerate() {
        let place = format!("Mietverhältnis {} ({})", index + 1, tenancy.mieter.trim());
        let Some(unit) = find_unit(&units, &tenancy.einheit) else {
            errors.push(
                &place,
                format!("Einheit „{}“ gibt es im Objekt nicht.", tenancy.einheit),
            );
            continue;
        };
        if !unit_ids.contains(&unit.id) {
            errors.push(
                &place,
                format!(
                    "{} gehört nicht zu den Einheiten der Abrechnung.",
                    unit.name
                ),
            );
            continue;
        }
        let start = parse_date(&tenancy.von, "von").map_err(|e| errors.push(&place, e));
        let end = optional_date(&tenancy.bis, "bis").map_err(|e| errors.push(&place, e));
        let (Ok(start), Ok(end)) = (start, end) else {
            continue;
        };
        let start = start.max(from);
        let end = end.unwrap_or(to).min(to);
        if start > end {
            errors.push(&place, "Die Mietzeit liegt nicht im Abrechnungszeitraum.");
            continue;
        }
        if tenancy.leerstand {
            match bundle::vacancy_values(&tenancy.einzelbetraege, &positions) {
                Ok(values) if !values.is_empty() => {
                    vacancy.insert(model::vacancy_key(unit.id, start), values);
                }
                Ok(_) => {}
                Err(message) => errors.push(&place, message),
            }
        }
        sections.push((index, unit.id, start, end));
    }
    if !errors.0.is_ok() {
        return Ok(None);
    }

    let id: i32 = db
        .query_one(
            "INSERT INTO operating_costs.statements
                 (property_id, period_from, period_to, letter_date, unit_ids, settings,
                  vacancy_direct, co2)
             VALUES ($1, $2::text::date, $3::text::date, $4::text::date, $5, $6, $7, $8)
             RETURNING id",
            &[
                &property.id,
                &from.iso(),
                &to.iso(),
                &letter_date.iso(),
                &unit_ids,
                &serde_json::to_value(&settings)?,
                &serde_json::to_value(&vacancy)?,
                &serde_json::to_value(bundle.co2.clone().unwrap_or_default())?,
            ],
        )
        .await?
        .get(0);
    let statement = model::statement(db, id).await?;

    // Mietverhältnisse der Eingangskontrolle zuordnen, abweichende Mietzeiten und
    // Mietverhältnisse nur dieser Abrechnung anlegen
    let contracts = model::contracts(db, &unit_ids).await?;
    let mut keys: Vec<(usize, i32)> = Vec::new();
    let mut used: Vec<i32> = Vec::new();
    let (mut matched, mut adjusted, mut local) = (0, 0, 0);
    for &(index, unit_id, start, end) in &sections {
        let tenancy = &bundle.mietverhaeltnisse[index];
        if tenancy.leerstand {
            continue;
        }
        let place = format!("Mietverhältnis {} ({})", index + 1, tenancy.mieter.trim());
        let language = match tenancy.sprache.trim() {
            "" => None,
            "de" => Some("de"),
            "en" => Some("en"),
            other => {
                errors.push(&place, format!("Sprache „{other}“: bitte de oder en."));
                continue;
            }
        };
        if !["", "sie", "du", "ihr"].contains(&tenancy.ansprache.trim()) {
            let other = tenancy.ansprache.trim();
            errors.push(
                &place,
                format!("Ansprache „{other}“: bitte sie, du oder ihr."),
            );
            continue;
        }
        let key = match choose(&contracts, &used, unit_id, &tenancy.mieter, start, end) {
            Some(contract) => {
                used.push(contract.id());
                matched += 1;
                let effective = (
                    contract.calc.start.max(from),
                    contract.calc.end.map_or(to, |e| e.min(to)),
                );
                if effective != (start, end) {
                    // Nur, was abweicht: ein Beginn vor dem Zeitraum oder ein offenes Ende bleibt
                    let new_start = if start == from && contract.calc.start <= from {
                        contract.calc.start
                    } else {
                        start
                    };
                    let new_end = if end == to && contract.calc.end.is_none_or(|e| e >= to) {
                        contract.calc.end
                    } else {
                        Some(end)
                    };
                    db.execute(
                        "INSERT INTO operating_costs.tenancies
                             (statement_id, contract_id, unit_id, start_date, end_date)
                         VALUES ($1, $2, $3, $4::text::date, $5::text::date)",
                        &[
                            &id,
                            &contract.id(),
                            &unit_id,
                            &new_start.iso(),
                            &new_end.map(Date::iso),
                        ],
                    )
                    .await?;
                    adjusted += 1;
                }
                contract.id()
            }
            None => {
                if tenancy.mieter.trim().is_empty() {
                    errors.push(&place, "Der Name der Mieter fehlt.");
                    continue;
                }
                let tenancy_id: i32 = db
                    .query_one(
                        "INSERT INTO operating_costs.tenancies
                             (statement_id, unit_id, tenant, start_date, end_date, language)
                         VALUES ($1, $2, $3, $4::text::date, $5::text::date, $6)
                         RETURNING id",
                        &[
                            &id,
                            &unit_id,
                            &tenancy.mieter.trim(),
                            &start.iso(),
                            &end.iso(),
                            &language.unwrap_or("de"),
                        ],
                    )
                    .await?
                    .get(0);
                local += 1;
                -tenancy_id
            }
        };
        keys.push((index, key));
    }
    if !errors.0.is_ok() {
        return Ok(None);
    }

    sync_letters(state, db, &statement, false).await?;
    fill_letters(db, &statement, bundle, &keys, &positions, &mut errors).await?;
    if !errors.0.is_ok() {
        return Ok(None);
    }
    // Vorauszahlungen: eine Summe aus der Datei, die von den Sollmieten abweicht, gilt als
    // abweichende Summe
    let view = View::load(db, id).await?;
    let mut overridden = 0;
    for &(index, key) in &keys {
        let tenancy = &bundle.mietverhaeltnisse[index];
        let Some(expected) = formula::evaluate(tenancy.vorauszahlungen.as_str())
            .map_err(|e| errors.push(&format!("Mietverhältnis {}", index + 1), e))
            .ok()
            .flatten()
        else {
            continue;
        };
        let current = view.outcome.part(key).map(|p| p.prepayments.total);
        if current == Some(expected) {
            continue;
        }
        let text = if tenancy.vorauszahlungen_text.trim().is_empty() {
            bundle::schedule_text(tenancy.vorauszahlungen.as_str())
        } else {
            tenancy.vorauszahlungen_text.trim().to_owned()
        };
        db.execute(
            "UPDATE operating_costs.letters
             SET inputs = inputs || jsonb_build_object('vorauszahlungen', $3::text,
                                                       'vorauszahlungen_text', $4::text)
             WHERE statement_id = $1 AND contract_id = $2",
            &[&id, &key, &tenancy.vorauszahlungen.as_str(), &text],
        )
        .await?;
        overridden += 1;
    }

    let summary = &mut errors.0.summary;
    summary.push(format!(
        "Mietverhältnisse: {}.",
        counts(&[
            (matched, "aus der Eingangskontrolle"),
            (adjusted, "davon mit abweichender Mietzeit"),
            (local, "nur in dieser Abrechnung"),
            (overridden, "mit abweichender Summe der Vorauszahlungen"),
        ])
    ));
    if !vacancy.is_empty() {
        summary.push(format!(
            "Einzelbeträge für {} Leerstand-Abschnitt(e).",
            vacancy.len()
        ));
    }
    for contract in contracts.iter().filter(|c| {
        !used.contains(&c.id()) && c.calc.start <= to && c.calc.end.is_none_or(|end| end >= from)
    }) {
        summary.push(format!(
            "Achtung: {} ({}) steht in der Eingangskontrolle, aber nicht in der Datei, und ist \
             Teil der Abrechnung.",
            contract.tenant(),
            units
                .iter()
                .find(|u| u.id == contract.calc.unit_id)
                .map_or("", |u| u.name.as_str())
        ));
    }
    // Hinweise der Rechnung, etwa fehlende Stände oder sich überschneidende Mietzeiten
    let view = View::load(db, id).await?;
    for error in &view.outcome.errors {
        errors
            .0
            .summary
            .push(format!("Hinweis der Abrechnung: {error}"));
    }
    Ok(Some(id))
}

fn find_unit<'a>(units: &'a [UnitRow], name: &str) -> Option<&'a UnitRow> {
    units.iter().find(|u| same(&u.name, name))
}

/// Das Mietverhältnis der Eingangskontrolle zu einem Abschnitt der Datei: dieselbe Einheit, die
/// Mietzeit überschneidet sich, und der Name passt oder der größte Teil der Mietzeit liegt darin
fn choose<'a>(
    contracts: &'a [ContractRow],
    used: &[i32],
    unit_id: i32,
    tenant: &str,
    start: Date,
    end: Date,
) -> Option<&'a ContractRow> {
    let days = start.days_until(end) + 1;
    contracts
        .iter()
        .filter(|c| c.calc.unit_id == unit_id && !used.contains(&c.id()))
        .filter_map(|c| {
            let from = c.calc.start.max(start);
            let to = c.calc.end.map_or(end, |e| e.min(end));
            let overlap = if from > to {
                0
            } else {
                from.days_until(to) + 1
            };
            let name = share_a_name(tenant, c.tenant());
            (overlap > 0 && (name || overlap * 2 >= days)).then_some((name, overlap, c))
        })
        .max_by_key(|(name, overlap, _)| (*name, *overlap))
        .map(|(_, _, c)| c)
}

async fn import_positions(
    db: &impl GenericClient,
    property_id: i32,
    bundle: &Bundle,
    errors: &mut Error<'_>,
) -> Result<Vec<PositionRow>, AppError> {
    let mut positions = model::positions(db, property_id).await?;
    let mut created = 0;
    for (index, position) in bundle.positionen.iter().enumerate() {
        let name = position.name.trim();
        let place = format!("Kostenposition {} ({name})", index + 1);
        if name.is_empty() {
            errors.push(&place, "Der Name fehlt.");
            continue;
        }
        let Some(key) = bundle::key(&position.schluessel) else {
            errors.push(
                &place,
                format!(
                    "Umlageschlüssel „{}“: bitte area, units, consumption oder direct.",
                    position.schluessel
                ),
            );
            continue;
        };
        let kind = position.zaehlerart.trim();
        if key == Key::Consumption && kind.is_empty() {
            errors.push(&place, "Bei Verbrauch fehlt die Zählerart, z. B. Wasser.");
            continue;
        }
        if let Some(existing) = positions.iter().find(|p| same(&p.name, name)) {
            if existing.key != key || (key == Key::Consumption && !same(&existing.meter_kind, kind))
            {
                errors.push(
                    &place,
                    format!(
                        "Die Kostenposition gibt es schon mit „{}{}“, in der Datei steht „{}{}“. \
                         Bitte angleichen.",
                        existing.key.label(),
                        if existing.key == Key::Consumption {
                            format!(" ({})", existing.meter_kind)
                        } else {
                            String::new()
                        },
                        key.label(),
                        if key == Key::Consumption {
                            format!(" ({kind})")
                        } else {
                            String::new()
                        },
                    ),
                );
            }
            continue;
        }
        let cost_type = position.kostenart.filter(|t| (1..=17).contains(t));
        let unit = if position.messeinheit.trim().is_empty() {
            "m³"
        } else {
            position.messeinheit.trim()
        };
        let sort = position.reihenfolge.unwrap_or(100);
        let kind = if key == Key::Consumption { kind } else { "" };
        let billing = Billing::parse(&position.abrechnung).unwrap_or(Billing::Yearly);
        let labor_kind = labor::Kind::parse(position.leistung.trim());
        let labor_percent = match parse_amount(position.arbeitsanteil.as_str(), false) {
            Ok(percent) if percent.is_none_or(|percent| percent <= labor::WHOLE) => percent,
            _ => {
                errors.push(&place, "arbeitsanteil: bitte Prozent zwischen 0 und 100.");
                continue;
            }
        };
        let id: i32 = db
            .query_one(
                "INSERT INTO operating_costs.positions
                     (property_id, name, key, meter_kind, meter_unit, cost_type, sort, note,
                      billing, labor_kind, labor_percent)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                         round($11::bigint / 100.0, 2)) RETURNING id",
                &[
                    &property_id,
                    &name,
                    &key.code(),
                    &kind,
                    &unit,
                    &cost_type,
                    &sort,
                    &position.notiz.trim(),
                    &billing.code(),
                    &labor_kind.map(labor::Kind::code),
                    &labor_percent,
                ],
            )
            .await?
            .get(0);
        positions.push(PositionRow {
            id,
            name: name.to_owned(),
            key,
            meter_kind: kind.to_owned(),
            meter_unit: unit.to_owned(),
            cost_type,
            category_ids: Vec::new(),
            sort,
            note: position.notiz.trim().to_owned(),
            billing,
            parent_id: None,
            labor_kind,
            labor_percent,
        });
        created += 1;
    }
    errors.0.summary.push(format!(
        "Kostenpositionen: {}.",
        counts(&[
            (created, "neu"),
            (
                bundle.positionen.len().saturating_sub(created),
                "schon vorhanden"
            )
        ])
    ));
    // Unterpositionen, erst wenn alle Positionen da sind
    for position in bundle
        .positionen
        .iter()
        .filter(|p| !p.teil_von.trim().is_empty())
    {
        let place = format!("Kostenposition {}", position.name.trim());
        let find = |name: &str| positions.iter().find(|p| same(&p.name, name)).cloned();
        let (Some(child), Some(group)) = (find(&position.name), find(&position.teil_von)) else {
            errors.push(
                &place,
                format!(
                    "Die Sammelposition „{}“ fehlt in der Datei.",
                    position.teil_von.trim()
                ),
            );
            continue;
        };
        if child.parent_id == Some(group.id) {
            continue;
        }
        let has_children = positions.iter().any(|p| p.parent_id == Some(child.id));
        if child.parent_id.is_some() || group.parent_id.is_some() || has_children {
            errors.push(
                &place,
                format!(
                    "Kann nicht Unterposition von {} werden: sie gehört schon zu einer anderen \
                     Sammelposition, hat selbst Unterpositionen, oder {} ist selbst \
                     Unterposition.",
                    group.name, group.name
                ),
            );
            continue;
        }
        db.execute(
            "UPDATE operating_costs.positions SET parent_id = $2 WHERE id = $1",
            &[&child.id, &group.id],
        )
        .await?;
        if let Some(p) = positions.iter_mut().find(|p| p.id == child.id) {
            p.parent_id = Some(group.id);
        }
    }
    Ok(positions)
}

/// Bescheide aus Dateien vor 0.16.0; gleiche (Position, gilt ab, Titel) werden übersprungen.
/// Neue teilen die Belege ohne Aufteilung im Verhältnis ihrer Beträge auf.
async fn import_notices(
    db: &impl GenericClient,
    property_id: i32,
    bundle: &Bundle,
    positions: &[PositionRow],
    errors: &mut Error<'_>,
) -> Result<(), AppError> {
    let mut created = 0;
    let mut new = Vec::new();
    for (index, notice) in bundle.bescheide.iter().enumerate() {
        let place = format!("Bescheid {} ({})", index + 1, notice.titel.trim());
        let find = |name: &str| positions.iter().find(|p| same(&p.name, name));
        let Some(group) = find(&notice.position) else {
            errors.push(
                &place,
                format!("Die Kostenposition „{}“ fehlt.", notice.position.trim()),
            );
            continue;
        };
        let Ok(from) = parse_date(&notice.von, "von").map_err(|e| errors.push(&place, e)) else {
            continue;
        };
        let Ok(to) = optional_date(&notice.bis, "bis").map_err(|e| errors.push(&place, e)) else {
            continue;
        };
        let total = parse_amount(notice.gesamt.as_str(), false)
            .map_err(|e| errors.push(&place, format!("gesamt: {e}")))
            .ok()
            .flatten();
        let mut shares = Vec::new();
        for share in &notice.anteile {
            let amount = match parse_amount(share.betrag.as_str(), false) {
                Ok(Some(amount)) => amount,
                Ok(None) => {
                    errors.push(&place, format!("{}: Der Betrag fehlt.", share.bezeichnung));
                    continue;
                }
                Err(e) => {
                    errors.push(&place, format!("{}: {e}", share.bezeichnung));
                    continue;
                }
            };
            let position_id = if share.position.trim().is_empty() {
                None
            } else {
                match find(&share.position) {
                    Some(p) if p.parent_id == Some(group.id) => Some(p.id),
                    _ => {
                        errors.push(
                            &place,
                            format!(
                                "{} ist keine Unterposition von {}.",
                                share.position.trim(),
                                group.name
                            ),
                        );
                        continue;
                    }
                }
            };
            shares.push((share.bezeichnung.trim().to_owned(), amount, position_id));
        }
        let title = notice.titel.trim();
        let exists = db
            .query_opt(
                "SELECT FROM operating_costs.splits
                 WHERE position_id = $1 AND valid_from = $2::text::date AND title = $3",
                &[&group.id, &from.iso(), &title],
            )
            .await?;
        if exists.is_some() || !errors.0.is_ok() {
            continue;
        }
        let content = Content {
            columns: vec![Installment {
                due: None,
                total: shares.iter().map(|(_, amount, _)| amount).sum(),
            }],
            rows: shares
                .into_iter()
                .map(|(label, amount, id)| Component {
                    label,
                    amounts: vec![amount],
                    target: id.map(|id| format!("p{id}")).unwrap_or_default(),
                })
                .collect(),
        };
        let id: i32 = db
            .query_one(
                "INSERT INTO operating_costs.splits
                     (position_id, title, valid_from, valid_to, total, reading, confirmed)
                 VALUES ($1, $2, $3::text::date, $4::text::date, round($5::bigint / 100.0, 2), $6,
                         true)
                 RETURNING id",
                &[
                    &group.id,
                    &title,
                    &from.iso(),
                    &to.map(Date::iso),
                    &total,
                    &serde_json::to_value(&content)?,
                ],
            )
            .await?
            .get(0);
        new.push(id);
        created += 1;
    }
    if errors.0.is_ok() {
        shares::apply_all(db, property_id, &new).await?;
    }
    if !bundle.bescheide.is_empty() {
        errors.0.summary.push(format!(
            "Bescheide: {}.",
            counts(&[
                (created, "neu"),
                (
                    bundle.bescheide.len().saturating_sub(created),
                    "schon vorhanden"
                )
            ])
        ));
    }
    Ok(())
}

async fn import_costs(
    db: &impl GenericClient,
    property_id: i32,
    bundle: &Bundle,
    positions: &[PositionRow],
    errors: &mut Error<'_>,
) -> Result<(), AppError> {
    // Belege, die es schon gibt, zählen je einmal: derselbe Beleg aus der Abrechnung des
    // Vorjahres wird übersprungen, zwei gleiche Zeilen in der Datei nicht
    let mut existing: Vec<(i32, Date, Date, i64)> = model::costs(db, property_id)
        .await?
        .iter()
        .map(|c| (c.position_id, c.from, c.to, c.amount))
        .collect();
    let (mut created, mut skipped) = (0, 0);
    for (index, cost) in bundle.belege.iter().enumerate() {
        let place = format!("Beleg {} ({})", index + 1, cost.position.trim());
        let Some(position) = positions.iter().find(|p| same(&p.name, &cost.position)) else {
            errors.push(
                &place,
                format!("Kostenposition „{}“ gibt es nicht.", cost.position.trim()),
            );
            continue;
        };
        let from = parse_date(&cost.von, "von").map_err(|e| errors.push(&place, e));
        let to = parse_date(&cost.bis, "bis").map_err(|e| errors.push(&place, e));
        let (Ok(from), Ok(to)) = (from, to) else {
            continue;
        };
        if to < from {
            errors.push(&place, "Das Ende der Leistung liegt vor ihrem Anfang.");
            continue;
        }
        let input = if cost.rechnung.trim().is_empty() {
            cost.betrag.as_str()
        } else {
            cost.rechnung.trim()
        };
        let amount = match formula::evaluate(input) {
            Ok(Some(amount)) => amount,
            Ok(None) => {
                errors.push(&place, "Der Betrag fehlt.");
                continue;
            }
            Err(message) => {
                errors.push(&place, message);
                continue;
            }
        };
        let labor = match formula::evaluate(cost.arbeitskosten.as_str()) {
            Ok(labor) => labor,
            Err(message) => {
                errors.push(&place, format!("arbeitskosten: {message}"));
                continue;
            }
        };
        let key = (position.id, from, to, amount);
        if let Some(found) = existing.iter().position(|k| *k == key) {
            existing.remove(found);
            skipped += 1;
            continue;
        }
        let formula = if formula::is_formula(input) {
            input
        } else {
            ""
        };
        let mut parts = Vec::new();
        for share in &cost.aufteilung {
            let child = positions
                .iter()
                .find(|p| same(&p.name, &share.position) && p.parent_id == Some(position.id));
            match (child, formula::evaluate_micro(share.betrag.as_str())) {
                (Some(child), Ok(Some(micro))) => parts.push((child.id, micro)),
                (None, _) => errors.push(
                    &place,
                    format!(
                        "{} ist keine Unterposition von {}.",
                        share.position.trim(),
                        position.name
                    ),
                ),
                (_, Ok(None)) => {
                    errors.push(&place, format!("{}: Der Betrag fehlt.", share.position));
                }
                (_, Err(message)) => {
                    errors.push(&place, format!("{}: {message}", share.position));
                }
            }
        }
        let id: i32 = db
            .query_one(
                "INSERT INTO operating_costs.costs
                     (position_id, amount, formula, service_from, service_to, note, labor)
                 VALUES ($1, round($2::bigint / 100.0, 2), $3, $4::text::date, $5::text::date, $6,
                         round($7::bigint / 100.0, 2))
                 RETURNING id",
                &[
                    &position.id,
                    &amount,
                    &formula,
                    &from.iso(),
                    &to.iso(),
                    &cost.notiz.trim(),
                    &labor,
                ],
            )
            .await?
            .get(0);
        if !parts.is_empty() {
            model::save_cost_split(db, id, None, &parts).await?;
        }
        created += 1;
    }
    errors.0.summary.push(format!(
        "Belege: {}.",
        counts(&[(created, "neu"), (skipped, "schon vorhanden")])
    ));
    Ok(())
}

/// Wo die Zähler stehen: eigene Tabellen oder die Zählerverwaltung (Service meters)
#[derive(Clone, Copy, PartialEq, Eq)]
enum MeterStore {
    Own,
    Service,
}

/// Hat die Zählerverwaltung Zähler für das Objekt, gehören die Stände dorthin (Rolle
/// meters_writer). Sonst in die eigenen Tabellen, wenn es dort schon Zähler gibt. Ohne Zähler
/// in die Zählerverwaltung, wenn sie beschreibbar ist.
async fn meter_store(
    db: &impl GenericClient,
    property_id: i32,
) -> Result<Result<MeterStore, String>, AppError> {
    let source = model::meter_source(db, property_id).await?;
    let writable: bool = db
        .query_one(
            "SELECT count(*) = 2 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'meters' AND c.relname IN ('meters', 'readings')
               AND has_schema_privilege(n.oid, 'USAGE')
               AND has_table_privilege(c.oid, 'SELECT, INSERT')
               AND (c.relname = 'meters' OR has_any_column_privilege(c.oid, 'UPDATE'))",
            &[],
        )
        .await?
        .get(0);
    Ok(
        match (source.external, writable, source.meters.is_empty()) {
            (true, true, _) | (false, true, true) => Ok(MeterStore::Service),
            (true, false, _) => Err(
                "Die Zähler dieses Objekts stehen in der Zählerverwaltung, die Nebenkosten dürfen \
             dort aber noch keine anlegen (Rolle meters_writer). Bitte den Stack in Portainer \
             aktualisieren, damit db-init die Rolle einrichtet."
                    .into(),
            ),
            (false, _, _) => Ok(MeterStore::Own),
        },
    )
}

async fn store_meters(
    db: &impl GenericClient,
    store: MeterStore,
    property_id: i32,
) -> Result<Vec<MeterRow>, AppError> {
    match store {
        MeterStore::Own => model::meters(db, property_id).await,
        // Alle, damit der Import keinen Zähler mit eigenem Vertrag des Mieters doppelt anlegt
        MeterStore::Service => Ok(model::service_meters(db, property_id, false)
            .await?
            .into_iter()
            .filter(|m| !m.derived)
            .collect()),
    }
}

async fn import_meters(
    db: &impl GenericClient,
    property_id: i32,
    units: &[UnitRow],
    bundle: &Bundle,
    note: &str,
    errors: &mut Error<'_>,
) -> Result<(), AppError> {
    if bundle.zaehler.is_empty() {
        return Ok(());
    }
    let store = match meter_store(db, property_id).await? {
        Ok(store) => store,
        Err(message) => {
            errors.push("Zähler", message);
            return Ok(());
        }
    };
    let mut meters = store_meters(db, store, property_id).await?;
    let (mut created, mut changed, mut same_value) = (0, 0, 0);
    let mut touched = Vec::new();
    for (index, meter) in bundle.zaehler.iter().enumerate() {
        let place = format!(
            "Zähler {} ({} {} {})",
            index + 1,
            meter.einheit.trim(),
            meter.zaehlerart.trim(),
            meter.zaehler.trim()
        );
        let unit_id = match meter.einheit.trim() {
            "" => None,
            name if same(name, "Hauptzähler") || same(name, "Objekt") => None,
            name => match find_unit(units, name) {
                Some(unit) => Some(unit.id),
                None => {
                    errors.push(&place, format!("Einheit „{name}“ gibt es im Objekt nicht."));
                    continue;
                }
            },
        };
        let kind = meter.zaehlerart.trim();
        if kind.is_empty() {
            errors.push(&place, "Die Zählerart fehlt.");
            continue;
        }
        let name = meter.zaehler.trim();
        let number = meter.nummer.trim();
        let installed =
            optional_date(&meter.eingebaut, "eingebaut").map_err(|e| errors.push(&place, e));
        let removed =
            optional_date(&meter.ausgebaut, "ausgebaut").map_err(|e| errors.push(&place, e));
        let (Ok(installed), Ok(removed)) = (installed, removed) else {
            continue;
        };
        let existing = meters.iter().find(|m| {
            m.unit_id == unit_id
                && same(&m.kind, kind)
                && same(&m.name, name)
                && (number.is_empty() || m.number.is_empty() || m.number == number)
        });
        let meter_id = match existing {
            Some(m) => m.id,
            None => {
                let measure = if meter.messeinheit.trim().is_empty() {
                    "m³"
                } else {
                    meter.messeinheit.trim()
                };
                let sql = match store {
                    MeterStore::Own => {
                        "INSERT INTO operating_costs.meters
                             (property_id, unit_id, kind, name, number, installed, removed, note)
                         VALUES ($1, $2, $3, $4, $5, $6::text::date, $7::text::date, $8)
                         RETURNING id"
                    }
                    MeterStore::Service => {
                        "INSERT INTO meters.meters
                             (property_id, unit_id, kind, name, number, installed, removed, note,
                              measure)
                         VALUES ($1, $2, $3, $4, $5, $6::text::date, $7::text::date, $8, $9)
                         RETURNING id"
                    }
                };
                let installed_text = installed.map(Date::iso);
                let removed_text = removed.map(Date::iso);
                let mut params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = vec![
                    &property_id,
                    &unit_id,
                    &kind,
                    &name,
                    &number,
                    &installed_text,
                    &removed_text,
                    &meter.notiz,
                ];
                if store == MeterStore::Service {
                    params.push(&measure);
                }
                let id: i32 = db.query_one(sql, &params).await?.get(0);
                meters.push(MeterRow {
                    id,
                    unit_id,
                    kind: kind.to_owned(),
                    name: name.to_owned(),
                    number: number.to_owned(),
                    installed,
                    removed,
                    note: meter.notiz.clone(),
                    derived: false,
                });
                created += 1;
                id
            }
        };
        touched.push(meter_id);
        for reading in &meter.staende {
            let date = match parse_date(&reading.datum, "datum") {
                Ok(date) => date,
                Err(message) => {
                    errors.push(&place, message);
                    continue;
                }
            };
            let value = match parse_reading(reading.stand.as_str()) {
                Ok(Some(value)) => value,
                Ok(None) => {
                    errors.push(&place, format!("Stand am {date} fehlt."));
                    continue;
                }
                Err(message) => {
                    errors.push(&place, message);
                    continue;
                }
            };
            let rows = match store {
                MeterStore::Own => {
                    db.execute(
                        "INSERT INTO operating_costs.readings (meter_id, read_on, value)
                         VALUES ($1, $2::text::date, round($3::bigint / 100.0, 2))
                         ON CONFLICT (meter_id, read_on) DO UPDATE SET value = excluded.value
                         WHERE readings.value IS DISTINCT FROM excluded.value",
                        &[&meter_id, &date.iso(), &value],
                    )
                    .await?
                }
                MeterStore::Service => {
                    db.execute(
                        "INSERT INTO meters.readings (meter_id, read_on, value, source, note)
                         VALUES ($1, $2::text::date, round($3::bigint / 100.0, 2), 'reading', $4)
                         ON CONFLICT (meter_id, read_on) DO UPDATE
                         SET value = excluded.value, source = 'reading', note = excluded.note
                         WHERE readings.value IS DISTINCT FROM excluded.value
                            OR readings.source <> 'reading'",
                        &[&meter_id, &date.iso(), &value, &note],
                    )
                    .await?
                }
            };
            if rows > 0 {
                changed += 1;
            } else {
                same_value += 1;
            }
        }
    }
    // Stände dürfen nicht fallen und müssen in die Einbauzeit fallen
    let readings_table = match store {
        MeterStore::Own => "operating_costs.readings",
        MeterStore::Service => "meters.readings",
    };
    let real = match store {
        MeterStore::Own => "true",
        MeterStore::Service => "source = 'reading'",
    };
    let rows = db
        .query(
            &format!(
                "SELECT meter_id, to_char(read_on, 'YYYY-MM-DD'), round(value * 100)::bigint
                 FROM {readings_table} WHERE meter_id = ANY($1) AND {real}
                 ORDER BY meter_id, read_on"
            ),
            &[&touched],
        )
        .await?;
    let mut previous: Option<(i32, Date, i64)> = None;
    for row in &rows {
        let (meter_id, value): (i32, i64) = (row.get(0), row.get(2));
        let Some(date) = Date::parse(row.get(1)) else {
            continue;
        };
        let Some(meter) = meters.iter().find(|m| m.id == meter_id) else {
            continue;
        };
        let label = meter.label(units);
        if meter.installed.is_some_and(|d| date < d) || meter.removed.is_some_and(|d| date > d) {
            errors.push(
                &label,
                format!("Ablesung am {date} liegt außerhalb der Einbauzeit."),
            );
        }
        if let Some((last_meter, last_date, last_value)) = previous
            && last_meter == meter_id
            && value < last_value
        {
            errors.push(
                &label,
                format!(
                    "Stand am {date} ist kleiner als am {last_date}. Bei einem Zählertausch den \
                     alten Zähler ausbauen und einen neuen anlegen."
                ),
            );
        }
        previous = Some((meter_id, date, value));
    }
    let place = match store {
        MeterStore::Own => "in den Nebenkosten",
        MeterStore::Service => "in der Zählerverwaltung",
    };
    errors.0.summary.push(format!(
        "Zähler {place}: {}; Stände: {}.",
        counts(&[
            (created, "neu"),
            (touched.len() - created.min(touched.len()), "vorhanden")
        ]),
        counts(&[(changed, "neu oder geändert"), (same_value, "unverändert")])
    ));
    Ok(())
}

/// Empfänger, Anrede, Sprache, Einzelbeträge und Anpassung aus der Datei in die Schreiben
async fn fill_letters(
    db: &impl GenericClient,
    statement: &Statement,
    bundle: &Bundle,
    keys: &[(usize, i32)],
    positions: &[PositionRow],
    errors: &mut Error<'_>,
) -> Result<(), AppError> {
    let letters = model::letters(db, statement.id).await?;
    for &(index, key) in keys {
        let tenancy = &bundle.mietverhaeltnisse[index];
        let place = format!("Mietverhältnis {} ({})", index + 1, tenancy.mieter.trim());
        let Some(letter) = letters.iter().find(|l| l.contract_id == key) else {
            errors.push(&place, "Das Mietverhältnis liegt nicht im Zeitraum.");
            continue;
        };
        let mut inputs = letter.inputs.clone();
        let set = |target: &mut String, value: &str| {
            if !value.trim().is_empty() {
                value.trim().clone_into(target);
            }
        };
        set(&mut inputs.empfaenger, &tenancy.empfaenger);
        set(&mut inputs.anrede, &tenancy.anrede);
        set(&mut inputs.sprache, &tenancy.sprache);
        set(&mut inputs.ansprache, &tenancy.ansprache);
        // Ohne Anrede in der Datei gilt die vorgeschlagene, passend zur Ansprache
        if tenancy.anrede.trim().is_empty() && inputs.tone() != letter.inputs.tone() {
            let people = crate::mail::addressees(db, key).await?;
            let language = if inputs.sprache == "en" { "en" } else { "de" };
            if let Some(greeting) =
                inputs
                    .tone()
                    .adjusted_greeting(&inputs.anrede, &people, &tenancy.mieter, language)
            {
                inputs.anrede = greeting;
            }
        }
        set(&mut inputs.zusatz, &tenancy.zusatz);
        for (name, value) in &tenancy.einzelbetraege {
            let Some(position) = positions.iter().find(|p| same(&p.name, name)) else {
                errors.push(&place, format!("Kostenposition „{name}“ gibt es nicht."));
                continue;
            };
            if position.key != Key::Direct {
                errors.push(
                    &place,
                    format!("„{name}“ wird nicht als Einzelbetrag verteilt."),
                );
                continue;
            }
            if let Err(message) = formula::evaluate(value.as_str()) {
                errors.push(&place, message);
                continue;
            }
            inputs
                .direkt
                .insert(position.id.to_string(), value.as_str().to_owned());
        }
        // Beim Import keine neue Vorauszahlung in die Eingangskontrolle, außer die Datei
        // will eine
        inputs.anpassung = match tenancy.anpassung.trim() {
            "" | "nein" => "nein".into(),
            "auto" => "auto".into(),
            "betrag" => "betrag".into(),
            other => {
                errors.push(
                    &place,
                    format!("anpassung „{other}“: bitte nein, auto oder betrag."),
                );
                continue;
            }
        };
        inputs.neue_vorauszahlung = tenancy.neue_vorauszahlung.as_str().to_owned();
        inputs.neue_ab = tenancy.neue_ab.trim().to_owned();
        inputs.hinterlegen = String::new();
        db.execute(
            "UPDATE operating_costs.letters SET inputs = $2 WHERE id = $1",
            &[&letter.id, &serde_json::to_value(&inputs)?],
        )
        .await?;
    }
    Ok(())
}

/// Die Abrechnung als Datei zum Import, z. B. in eine andere Installation
pub async fn export(State(state): State<Shared>, Path(id): Path<i32>) -> PageResult {
    let db = state.db().await?;
    let view = View::load(&**db, id).await?;
    let source = model::meter_source(&**db, view.property.id).await?;
    let bundle = bundle::export(&view, &source.meters, &source.readings);
    let mut body = serde_json::to_vec_pretty(&bundle)?;
    body.push(b'\n');
    let name = format!(
        "abrechnung-{}-{}",
        slug(&view.property.name),
        view.statement.from.iso_month()
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}.json\""),
            ),
        ],
        body,
    )
        .into_response())
}
