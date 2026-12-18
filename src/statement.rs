//! Eine Abrechnung mit allem, was dazugehört: geladen, gerechnet und als Daten für die
//! Vorlage aufbereitet. Dazu das Erzeugen der Schreiben und das Eintragen einer neuen
//! Vorauszahlung in die Eingangskontrolle.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use tokio_postgres::GenericClient;

use crate::{
    calc::{self, Key, Outcome},
    date::Date,
    format::{euro, euro_en},
    formula,
    model::{
        self, ContractRow, CostRow, LetterRow, MeterRow, PositionRow, Property, Sender, Statement,
        TenancyRow, UnitRow, is_missing_access,
    },
    store::Store,
    web::{AppError, Shared},
};

/// Neue monatliche Vorauszahlung nach § 560 Abs. 4 BGB
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adjustment {
    pub old: i64,
    pub new: i64,
    pub from: Date,
    /// Aus der Nachzahlung vorgeschlagen, nicht von Hand eingetragen
    pub suggested: bool,
}

pub struct View {
    pub property: Property,
    /// Alle Einheiten des Objekts
    pub units: Vec<UnitRow>,
    pub statement: Statement,
    /// Mietverhältnisse der Einheiten der Abrechnung, mit den Mietzeiten der Abrechnung
    pub contracts: Vec<ContractRow>,
    /// Abweichende Mietzeiten und Mietverhältnisse nur dieser Abrechnung
    pub tenancies: Vec<TenancyRow>,
    pub positions: Vec<PositionRow>,
    pub costs: Vec<CostRow>,
    pub letters: Vec<LetterRow>,
    pub sender: Sender,
    pub outcome: Outcome,
    /// Ungültige Eingaben je Schreiben, z. B. ein Einzelbetrag
    pub input_errors: BTreeMap<i32, Vec<String>>,
}

pub struct Data {
    pub property: Property,
    pub units: Vec<UnitRow>,
    pub statement: Statement,
    /// Mietverhältnisse der Eingangskontrolle; `compute` wendet `tenancies` darauf an
    pub contracts: Vec<ContractRow>,
    pub tenancies: Vec<TenancyRow>,
    pub positions: Vec<PositionRow>,
    pub costs: Vec<CostRow>,
    pub meters: Vec<MeterRow>,
    pub readings: Vec<calc::Reading>,
    pub letters: Vec<LetterRow>,
    pub sender: Sender,
}

impl View {
    pub async fn load(db: &impl GenericClient, statement_id: i32) -> Result<Self, AppError> {
        let statement = model::statement(db, statement_id).await?;
        let property = model::property(db, statement.property_id).await?;
        let units = model::units(db, property.id).await?;
        let contracts = model::contracts(db, &statement.unit_ids).await?;
        let tenancies = model::tenancies(db, statement.id).await?;
        let source = model::meter_source(db, property.id).await?;
        Ok(Self::compute(Data {
            tenancies,
            positions: model::positions(db, property.id).await?,
            costs: model::costs(db, property.id).await?,
            meters: source.meters,
            readings: source.readings,
            letters: model::letters(db, statement.id).await?,
            sender: model::sender(db).await?,
            property,
            units,
            statement,
            contracts,
        }))
    }

    pub fn compute(mut data: Data) -> Self {
        model::apply_tenancies(
            &mut data.contracts,
            &data.tenancies,
            &data.statement.unit_ids,
        );
        let mut input_errors: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        let mut direct = BTreeMap::new();
        let mut prepayment_override = BTreeMap::new();
        for letter in &data.letters {
            let mut errors = Vec::new();
            for position in data.positions.iter().filter(|p| p.key == Key::Direct) {
                let text = letter
                    .inputs
                    .direkt
                    .get(&position.id.to_string())
                    .map_or("", String::as_str);
                match formula::evaluate(text) {
                    Ok(Some(amount)) => {
                        direct.insert((letter.contract_id, position.id), amount);
                    }
                    Ok(None) => {}
                    Err(message) => errors.push(format!("{}: {message}", position.name)),
                }
            }
            match formula::evaluate(&letter.inputs.vorauszahlungen) {
                Ok(Some(amount)) => {
                    prepayment_override.insert(letter.contract_id, amount);
                }
                Ok(None) => {}
                Err(message) => errors.push(format!("Vorauszahlungen: {message}")),
            }
            if !errors.is_empty() {
                input_errors.insert(letter.id, errors);
            }
        }
        // Einzelbeträge des Leerstands
        let mut vacancy_direct = BTreeMap::new();
        let mut vacancy_errors = Vec::new();
        for (key, values) in &data.statement.vacancy_direct {
            let Some((unit_id, from)) = model::parse_vacancy_key(key) else {
                continue;
            };
            for position in data.positions.iter().filter(|p| p.key == Key::Direct) {
                let text = values
                    .get(&position.id.to_string())
                    .map_or("", String::as_str);
                match formula::evaluate(text) {
                    Ok(Some(amount)) => {
                        vacancy_direct.insert((unit_id, from, position.id), amount);
                    }
                    Ok(None) => {}
                    Err(message) => vacancy_errors
                        .push(format!("Leerstand ab {from}, {}: {message}", position.name)),
                }
            }
        }
        let included: Vec<calc::Unit> = data
            .units
            .iter()
            .filter(|unit| data.statement.unit_ids.contains(&unit.id))
            .map(UnitRow::calc)
            .collect();
        let contracts: Vec<calc::Contract> =
            data.contracts.iter().map(|c| c.calc.clone()).collect();
        let positions: Vec<calc::Position> = data.positions.iter().map(PositionRow::calc).collect();
        let costs: Vec<calc::Cost> = data.costs.iter().map(CostRow::calc).collect();
        let meters: Vec<calc::Meter> = data.meters.iter().map(MeterRow::calc).collect();
        let mut outcome = calc::calculate(&calc::Input {
            from: data.statement.from,
            to: data.statement.to,
            units: &included,
            contracts: &contracts,
            positions: &positions,
            costs: &costs,
            meters: &meters,
            readings: &data.readings,
            direct: &direct,
            vacancy_direct: &vacancy_direct,
            prepayment_override: &prepayment_override,
        });
        outcome.errors.extend(vacancy_errors);
        Self {
            property: data.property,
            units: data.units,
            statement: data.statement,
            contracts: data.contracts,
            tenancies: data.tenancies,
            positions: data.positions,
            costs: data.costs,
            letters: data.letters,
            sender: data.sender,
            outcome,
            input_errors,
        }
    }

    pub fn unit(&self, id: i32) -> Option<&UnitRow> {
        self.units.iter().find(|unit| unit.id == id)
    }

    pub fn unit_name(&self, id: i32) -> String {
        self.unit(id)
            .map_or_else(String::new, |unit| unit.name.clone())
    }

    pub fn contract(&self, id: i32) -> Option<&ContractRow> {
        self.contracts.iter().find(|contract| contract.id() == id)
    }

    /// Sprache eines Schreibens: eingetragen, sonst die des Mietverhältnisses
    pub fn language(&self, letter: &LetterRow) -> &'static str {
        let chosen = letter.inputs.sprache.trim();
        let language = if chosen.is_empty() {
            self.contract(letter.contract_id)
                .map_or("de", |contract| contract.language.as_str())
        } else {
            chosen
        };
        if language == "en" { "en" } else { "de" }
    }

    pub fn letter_for(&self, contract_id: i32) -> Option<&LetterRow> {
        self.letters.iter().find(|l| l.contract_id == contract_id)
    }

    /// Erster Monat einer neuen Vorauszahlung, ohne Eingabe der Monat nach dem Schreiben
    pub fn adjustment_month(&self, letter: &LetterRow) -> Result<Date, String> {
        let text = letter.inputs.neue_ab.trim();
        if text.is_empty() {
            return Ok(self.statement.letter_date.first_of_month().add_months(1));
        }
        Date::parse_month(text)
            .ok_or_else(|| format!("„{text}“ ist kein Monat (JJJJ-MM) für die neue Vorauszahlung."))
    }

    /// Neue Vorauszahlung: von Hand eingetragen oder ab der Schwelle vorgeschlagen. Keine,
    /// wenn das Mietverhältnis vorher endet.
    pub fn adjustment(&self, letter: &LetterRow) -> Result<Option<Adjustment>, String> {
        let inputs = &letter.inputs;
        if inputs.anpassung == "nein" {
            return Ok(None);
        }
        let (Some(part), Some(contract)) = (
            self.outcome.part(letter.contract_id),
            self.contract(letter.contract_id),
        ) else {
            return Ok(None);
        };
        let from = self.adjustment_month(letter)?;
        if contract.calc.end.is_some_and(|end| end < from) {
            return Ok(None);
        }
        // Bisher: die Vorauszahlung im Monat davor. Nach dem Eintragen in die
        // Eingangskontrolle gilt ab `from` schon die neue.
        let Some(current) = contract
            .calc
            .amount_at(from.add_months(-1))
            .or_else(|| contract.calc.amount_at(from))
            .map(|a| a.prepayment)
        else {
            return Ok(None);
        };
        if inputs.anpassung == "betrag" {
            let new = formula::evaluate(&inputs.neue_vorauszahlung)
                .map_err(|message| format!("Neue Vorauszahlung: {message}"))?
                .ok_or("Bitte die neue Vorauszahlung eintragen.")?;
            if new < 0 {
                return Err("Die neue Vorauszahlung darf nicht negativ sein.".into());
            }
            return Ok((new != current).then_some(Adjustment {
                old: current,
                new,
                from,
                suggested: false,
            }));
        }
        let settings = &self.statement.settings;
        Ok(
            calc::suggestion(part, current, settings.threshold(), settings.step()).map(|new| {
                Adjustment {
                    old: current,
                    new,
                    from,
                    suggested: true,
                }
            }),
        )
    }

    /// Alles, was das Schreiben verhindert
    pub fn letter_errors(&self, letter: &LetterRow) -> Vec<String> {
        let mut errors = self.outcome.errors.clone();
        if !self.sender.is_complete() {
            errors.push(
                "Der Absender fehlt. Er wird bei den Mietanpassungsschreiben eingetragen \
                 (Objekte → Schreiben → Absender)."
                    .into(),
            );
        }
        match self.outcome.part(letter.contract_id) {
            Some(part) => errors.extend(part.errors.iter().cloned()),
            None => errors
                .push("Das Mietverhältnis liegt nicht mehr im Zeitraum dieser Abrechnung.".into()),
        }
        if let Some(input) = self.input_errors.get(&letter.id) {
            errors.extend(input.iter().cloned());
        }
        if let Err(message) = self.adjustment(letter) {
            errors.push(message);
        }
        if letter.inputs.empfaenger.trim().is_empty() {
            errors.push("Der Empfänger fehlt.".into());
        }
        errors
    }

    /// Daten eines Schreibens für die Vorlage. Setzt voraus, dass `letter_errors` leer ist.
    pub fn brief(&self, letter: &LetterRow) -> Result<Value, String> {
        let part = self
            .outcome
            .part(letter.contract_id)
            .ok_or("Mietverhältnis nicht in der Abrechnung")?;
        let unit = self.unit(part.unit_id);
        let tenant = self
            .contract(letter.contract_id)
            .map_or(letter.tenant.as_str(), ContractRow::tenant);
        let language = self.language(letter);
        let mut posten = Vec::new();
        let mut kinds: Vec<&str> = Vec::new();
        for position in &self.positions {
            let (Some(total), Some(line)) =
                (self.outcome.total(position.id), part.line(position.id))
            else {
                continue;
            };
            if !kinds.contains(&position.key.code()) {
                kinds.push(position.key.code());
            }
            let belege: Vec<Value> = total
                .prorated
                .iter()
                .filter_map(|prorated| {
                    let cost = self.costs.iter().find(|c| c.id == prorated.cost_id)?;
                    Some(json!({
                        "text": cost.note,
                        "von": cost.from.iso(),
                        "bis": cost.to.iso(),
                        "betrag": cost.amount,
                        "tage": prorated.days,
                        "tage_gesamt": prorated.service_days,
                        "im_zeitraum": prorated.amount,
                    }))
                })
                .collect();
            posten.push(json!({
                "name": position.name,
                "art": position.key.code(),
                "schluessel": position.key_text_in(language),
                "zeitanteilig": position.key.by_time() && part.is_partial(self.outcome.days),
                "menge_gesamt": total.quantity,
                "menge_anteil": line.quantity,
                "mengeneinheit": position.quantity_unit(),
                "gesamt": total.billed(),
                "anteil": line.share,
                "belege": belege,
            }));
        }
        let prepayments = &part.prepayments;
        let schedule = if prepayments.overridden {
            letter.inputs.vorauszahlungen_text.trim().to_owned()
        } else {
            prepayments
                .parts
                .iter()
                .map(|(months, amount)| {
                    let amount = if language == "en" {
                        euro_en(*amount)
                    } else {
                        euro(*amount)
                    };
                    format!("{months} × {amount}")
                })
                .collect::<Vec<_>>()
                .join(" + ")
        };
        let (hinweis, nachzahlung, guthaben, gruss) = self.statement.settings.texts(language);
        let payment = match part.balance {
            balance if balance < 0 => nachzahlung.trim(),
            balance if balance > 0 => guthaben.trim(),
            _ => "",
        };
        let adjustment = self.adjustment(letter)?.map(|a| {
            json!({
                "alt": a.old,
                "neu": a.new,
                "ab": a.from.iso(),
                "differenz": a.new - a.old,
            })
        });
        let unit_text = unit.map_or_else(String::new, |unit| {
            if unit.location.is_empty() || unit.location == unit.name {
                unit.name.clone()
            } else {
                format!("{} ({})", unit.name, unit.location)
            }
        });
        Ok(json!({
            "sprache": language,
            "datum": self.statement.letter_date.iso(),
            "empfaenger": letter.inputs.empfaenger.trim(),
            "anrede": letter.inputs.anrede.trim(),
            "gruss": gruss.trim(),
            "mieter": tenant,
            "objekt": {
                "name": self.property.name,
                "anschrift": self.property.address(),
            },
            "einheit": unit_text,
            "zeitraum": {
                "von": self.statement.from.iso(),
                "bis": self.statement.to.iso(),
                "tage": self.outcome.days,
            },
            "mietzeit": {
                "von": part.from.iso(),
                "bis": part.to.iso(),
                "tage": part.days,
                "anteilig": part.is_partial(self.outcome.days),
            },
            "posten": posten,
            "schluessel_arten": kinds,
            "kosten": part.cost,
            "vorauszahlungen": {
                "betrag": prepayments.total,
                "aufstellung": schedule,
                "abweichend": prepayments.overridden,
            },
            "ergebnis": part.balance,
            "nachzahlung": part.balance < 0,
            "guthaben": part.balance > 0,
            "betrag": part.balance.abs(),
            "zahlung": payment,
            "anpassung": adjustment,
            "hinweis": hinweis.trim(),
            "zusatz": letter.inputs.zusatz.trim(),
            "einzelbelege": self.statement.settings.einzelbelege == "ja",
        }))
    }
}

/// Daten der Vorlage rahmen.tex für ein oder mehrere Schreiben
pub fn document(sender: &Value, briefe: Vec<Value>) -> Value {
    json!({ "absender": sender, "briefe": briefe })
}

/// Erzeugt das Schreiben eines Mietverhältnisses und trägt auf Wunsch die neue Vorauszahlung
/// ein. Gibt Meldungen zurück, wenn es nicht geht.
pub async fn generate(
    state: &Shared,
    db: &mut deadpool_postgres::Object,
    view: &View,
    letter: &LetterRow,
) -> Result<Result<String, Vec<String>>, AppError> {
    let errors = view.letter_errors(letter);
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    let brief = match view.brief(letter) {
        Ok(brief) => brief,
        Err(message) => return Ok(Err(vec![message])),
    };
    let sender = view.sender.context();
    let tex =
        match state
            .templates
            .render("rahmen.tex", &document(&sender, vec![brief.clone()]), None)
        {
            Ok(tex) => tex,
            Err(message) => return Ok(Err(vec![format!("Vorlage: {message}")])),
        };
    let pdf = match state.builder.build(&tex).await {
        Ok(pdf) => pdf,
        Err(error) => return Ok(Err(vec![error.to_string()])),
    };
    let Some(part) = view.outcome.part(letter.contract_id) else {
        return Ok(Err(vec!["Mietverhältnis nicht in der Abrechnung".into()]));
    };
    let adjustment = view.adjustment(letter).ok().flatten();
    let tenant = view
        .contract(letter.contract_id)
        .map_or(letter.tenant.clone(), |c| c.tenant().to_owned());
    let file = Store::name(
        letter.id,
        &view.statement.letter_date.iso(),
        "Betriebskosten",
        &tenant,
    );
    let stored = json!({ "absender": sender, "brief": brief });
    let tx = db.transaction().await?;
    let old_file: String = tx
        .query_one(
            "UPDATE operating_costs.letters l SET context = $2, tenant = $3, unit = $4,
                 costs = round($5::bigint / 100.0, 2), prepayments = round($6::bigint / 100.0, 2),
                 balance = round($7::bigint / 100.0, 2),
                 new_prepayment = round($8::bigint / 100.0, 2),
                 new_prepayment_from = $9::text::date, file = $10, generated_at = now(),
                 -- Eingetragen bleibt nur, was das neue Schreiben unverändert ankündigt
                 recorded = o.recorded
                     AND o.new_prepayment IS NOT DISTINCT FROM round($8::bigint / 100.0, 2)
                     AND o.new_prepayment_from IS NOT DISTINCT FROM $9::text::date
             FROM operating_costs.letters o WHERE l.id = $1 AND o.id = l.id
             RETURNING o.file",
            &[
                &letter.id,
                &stored,
                &tenant,
                &view.unit_name(part.unit_id),
                &part.cost,
                &part.prepayments.total,
                &part.balance,
                &adjustment.as_ref().map(|a| a.new),
                &adjustment.as_ref().map(|a| a.from.iso()),
                &file,
            ],
        )
        .await?
        .get(0);
    let mut notice = format!("Abrechnung für {tenant} erzeugt.");
    if let Some(adjustment) = adjustment
        .as_ref()
        .filter(|_| letter.inputs.hinterlegen == "ja")
    {
        match record(&*tx, letter.id, letter.contract_id, adjustment).await? {
            Ok(text) => notice.push_str(&format!(" {text}")),
            Err(message) => return Ok(Err(vec![message])),
        }
    }
    state.files.save(&file, &tex, &pdf).await?;
    tx.commit().await?;
    if !old_file.is_empty()
        && old_file != file
        && let Err(error) = state.files.delete(&old_file).await
    {
        eprintln!("Alte Dateien {old_file} nicht gelöscht: {error:#}");
    }
    Ok(Ok(notice))
}

/// Trägt die neue Vorauszahlung als Sollmiete in die Eingangskontrolle ein: im Monat der
/// Änderung mit der dann geltenden Kaltmiete, und in späteren Sollmieten, die noch die alte
/// Vorauszahlung haben, etwa den Stufen einer Staffelmiete.
pub async fn record(
    db: &impl GenericClient,
    letter_id: i32,
    contract_id: i32,
    adjustment: &Adjustment,
) -> Result<Result<String, String>, AppError> {
    let note = format!(
        "Anpassung der Vorauszahlung nach der Betriebskostenabrechnung (§ 560 Abs. 4 BGB), \
         bisher {}",
        euro(adjustment.old)
    );
    let month = adjustment.from.iso();
    let inserted = db
        .execute(
            "INSERT INTO rent_check.amounts AS a
                 (contract_id, valid_from, base_rent, prepayment, reason, note)
             SELECT $1, $2::text::date, b.base_rent, round($3::bigint / 100.0, 2), 'prepayment', $4
             FROM (SELECT base_rent FROM rent_check.amounts
                   WHERE contract_id = $1 AND valid_from <= $2::text::date
                   ORDER BY valid_from DESC LIMIT 1) b
             ON CONFLICT (contract_id, valid_from) DO UPDATE
             SET prepayment = excluded.prepayment,
                 note = coalesce(nullif(a.note, ''), excluded.note)",
            &[&contract_id, &month, &adjustment.new, &note],
        )
        .await;
    match inserted {
        Ok(0) => {
            return Ok(Err(
                "Für den Monat der neuen Vorauszahlung gibt es noch keine Sollmiete.".into(),
            ));
        }
        Ok(_) => {}
        Err(error) if is_missing_access(&error) => {
            return Ok(Err(
                "Die Eingangskontrolle nimmt noch keine Sollmieten von hier an (Rolle \
                 rent_check_amounts_writer). Den Stack neu starten, damit db-init sie \
                 einrichtet, oder „Neue Vorauszahlung eintragen“ abwählen."
                    .into(),
            ));
        }
        Err(error) => return Err(error.into()),
    }
    let later = db
        .execute(
            "UPDATE rent_check.amounts SET prepayment = round($3::bigint / 100.0, 2)
             WHERE contract_id = $1 AND valid_from > $2::text::date
               AND prepayment = $4::bigint / 100.0",
            &[&contract_id, &month, &adjustment.new, &adjustment.old],
        )
        .await?;
    db.execute(
        "UPDATE operating_costs.letters SET recorded = true WHERE id = $1",
        &[&letter_id],
    )
    .await?;
    let mut text = format!(
        "Die Vorauszahlung von {} ab {} steht in der Eingangskontrolle",
        euro(adjustment.new),
        adjustment.from.short_month()
    );
    if later > 0 {
        text.push_str(&format!(", auch in {later} späteren Sollmiete(n)"));
    }
    text.push('.');
    Ok(Ok(text))
}

/// Beispieldaten für die Prüfung hochgeladener Vorlagen: eine Abrechnung mit Nachzahlung und
/// Anpassung, eine mit Guthaben und Teilzeitraum
pub mod sample {
    use super::*;
    use crate::model::{LetterInput, Settings};

    fn d(text: &str) -> Date {
        Date::parse(text).unwrap_or(Date {
            year: 2026,
            month: 1,
            day: 1,
        })
    }

    fn position(id: i32, name: &str, key: Key, cost_type: i16) -> PositionRow {
        PositionRow {
            id,
            name: name.into(),
            key,
            meter_kind: if key == Key::Consumption {
                "Wasser".into()
            } else {
                String::new()
            },
            meter_unit: "m³".into(),
            cost_type: Some(cost_type),
            category_ids: Vec::new(),
            sort: id,
            note: String::new(),
            billing: crate::period::Billing::Yearly,
        }
    }

    fn letter(id: i32, contract_id: i32, recipient: &str, heating: &str) -> LetterRow {
        LetterRow {
            id,
            statement_id: 1,
            contract_id,
            inputs: LetterInput {
                empfaenger: recipient.into(),
                anrede: "Sehr geehrte Damen und Herren,".into(),
                direkt: BTreeMap::from([("1".to_owned(), heating.to_owned())]),
                anpassung: "auto".into(),
                hinterlegen: "ja".into(),
                zusatz: "Zusatz mit Sonderzeichen: 50 % & § 2 BetrKV.".into(),
                ..LetterInput::default()
            },
            context: None,
            tenant: String::new(),
            new_prepayment: None,
            new_from: None,
            file: String::new(),
            generated: None,
            recorded: false,
        }
    }

    pub fn view() -> View {
        let contract =
            |id: i32, unit_id: i32, start: &str, end: Option<&str>, prepayment: i64| ContractRow {
                calc: calc::Contract {
                    id,
                    tenant: format!("Mieterin {id} & Co."),
                    unit_id,
                    start: d(start),
                    end: end.map(d),
                    amounts: vec![calc::Amount {
                        from: d("2020-01-01"),
                        prepayment,
                    }],
                },
                // Das zweite Schreiben englisch, damit beide Vorlagen geprüft werden
                language: if id == 2 { "en" } else { "de" }.into(),
                local: false,
                original: None,
            };
        let unit = |id: i32, name: &str, area: i64| UnitRow {
            id,
            name: name.into(),
            kind: "apartment".into(),
            location: "Erdgeschoss".into(),
            area: Some(area),
        };
        let cost = |id: i32, position_id: i32, amount: i64, from: &str, to: &str| CostRow {
            id,
            position_id,
            amount,
            formula: String::new(),
            from: d(from),
            to: d(to),
            note: format!("Beleg {id} – Abschlag_1"),
            transaction_id: None,
            transaction_part: 0,
        };
        let meter = |id: i32, unit_id: i32| MeterRow {
            id,
            unit_id: Some(unit_id),
            kind: "Wasser".into(),
            name: "Bad".into(),
            number: String::new(),
            installed: None,
            removed: None,
            note: String::new(),
            derived: false,
        };
        let reading = |meter_id: i32, date: &str, value: i64| calc::Reading {
            meter_id,
            date: d(date),
            value,
            estimated: false,
        };
        let mut settings = Settings::defaults();
        settings.hinweis = "Zur Information: Der Gasanbieter wurde gewechselt.".into();
        settings.einzelbelege = "ja".into();
        View::compute(Data {
            property: Property {
                id: 1,
                name: "Musterstraße 1".into(),
                street: "Musterstraße 1".into(),
                postal_code: "12345".into(),
                city: "Musterstadt".into(),
                billing_start: 6,
                billing_months: 12,
            },
            units: vec![unit(1, "Wohnung 1", 9_096), unit(2, "Wohnung 2", 8_155)],
            statement: Statement {
                id: 1,
                property_id: 1,
                from: d("2025-06-01"),
                to: d("2026-05-31"),
                letter_date: d("2026-07-10"),
                unit_ids: vec![1, 2],
                settings,
                vacancy_direct: BTreeMap::new(),
            },
            tenancies: Vec::new(),
            contracts: vec![
                contract(1, 1, "2019-01-01", None, 15_000),
                contract(2, 2, "2025-08-01", None, 25_000),
            ],
            positions: vec![
                position(1, "Heizungskosten", Key::Direct, 4),
                position(2, "Wasser", Key::Consumption, 2),
                position(3, "Grundsteuer", Key::Area, 1),
                position(4, "Müll", Key::Units, 8),
            ],
            costs: vec![
                cost(1, 2, 70_264, "2025-06-01", "2026-05-31"),
                cost(2, 3, 87_572, "2025-01-01", "2026-12-31"),
                cost(3, 4, 46_152, "2025-06-01", "2026-05-31"),
            ],
            meters: vec![meter(1, 1), meter(2, 2)],
            readings: vec![
                reading(1, "2025-05-31", 100_000),
                reading(1, "2026-05-31", 110_000),
                reading(2, "2025-05-31", 50_000),
                reading(2, "2026-05-31", 56_000),
            ],
            letters: vec![
                letter(
                    1,
                    1,
                    "Mieterin 1\nMusterstraße 1\n12345 Musterstadt",
                    "1414,85",
                ),
                letter(2, 2, "Mieter 2\nMusterstraße 1\n12345 Musterstadt", "300"),
            ],
            sender: Sender {
                name: "Erika Mustermann".into(),
                street: "Beispielweg 2".into(),
                postal_code: "12345".into(),
                city: "Musterstadt".into(),
                phone: "0123 456789".into(),
                email: "erika@example.org".into(),
                iban: "DE02 1203 0000 0000 2020 51".into(),
                bank: "Beispielbank".into(),
                signature: String::new(),
                plural: false,
            },
        })
    }

    /// Daten für rahmen.tex mit beiden Schreiben
    pub fn document() -> Result<Value, String> {
        let view = view();
        let briefe = view
            .letters
            .iter()
            .map(|letter| view.brief(letter))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(super::document(&view.sender.context(), briefe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_letters_from_sample_data() {
        let view = sample::view();
        assert!(view.outcome.errors.is_empty(), "{:?}", view.outcome.errors);
        for letter in &view.letters {
            assert!(
                view.letter_errors(letter).is_empty(),
                "{:?}",
                view.letter_errors(letter)
            );
        }
        let first = view.brief(&view.letters[0]).unwrap();
        assert_eq!(first["mietzeit"]["anteilig"], false);
        assert_eq!(first["posten"][0]["schluessel"], "lt. Abrechnung");
        assert_eq!(
            first["vorauszahlungen"]["aufstellung"],
            "12 × 150,00\u{a0}€"
        );
        // Kosten über der Schwelle: Vorschlag auf volle 5 €
        let adjustment = view.adjustment(&view.letters[0]).unwrap().unwrap();
        assert_eq!(adjustment.from, Date::parse("2026-08-01").unwrap());
        assert!(adjustment.suggested);
        assert_eq!((adjustment.new - adjustment.old) % 500, 0);
        let second = view.brief(&view.letters[1]).unwrap();
        assert_eq!(second["mietzeit"]["anteilig"], true);
        assert_eq!(second["mietzeit"]["tage"], 304);
        assert_eq!(second["guthaben"], true);
        assert!(view.adjustment(&view.letters[1]).unwrap().is_none());
        assert!(sample::document().is_ok());
    }

    /// Rendert die mitgelieferten Vorlagen mit den Beispieldaten. Mit `TEX_OUT=<Datei>`
    /// landet das LaTeX dort, etwa für einen Probelauf mit latex-builder.
    #[test]
    fn renders_the_builtin_templates() {
        let templates = crate::tex::Templates::new(std::path::PathBuf::from("/nicht-vorhanden"));
        let tex = templates
            .render("rahmen.tex", &sample::document().unwrap(), None)
            .unwrap();
        assert!(tex.contains("Betriebskostenabrechnung"));
        assert!(tex.contains("Mieterin 1 \\& Co."), "{tex}");
        // Das zweite Schreiben ist englisch
        assert!(
            tex.contains("Service charge statement 1 June 2025"),
            "{tex}"
        );
        assert!(tex.contains("Kind regards"), "{tex}");
        assert!(tex.contains("m² living space"), "{tex}");
        assert!(tex.contains("\\selectlanguage{british}"), "{tex}");
        if let Ok(path) = std::env::var("TEX_OUT") {
            std::fs::write(path, &tex).unwrap();
        }
    }

    #[test]
    fn manual_adjustment_and_errors() {
        let mut view = sample::view();
        view.letters[1].inputs.anpassung = "betrag".into();
        view.letters[1].inputs.neue_vorauszahlung = "220".into();
        view.letters[1].inputs.neue_ab = "2026-09".into();
        let adjustment = view.adjustment(&view.letters[1]).unwrap().unwrap();
        assert_eq!((adjustment.old, adjustment.new), (25_000, 22_000));
        assert_eq!(adjustment.from, Date::parse("2026-09-01").unwrap());
        view.letters[1].inputs.neue_ab = "9/26".into();
        assert!(!view.letter_errors(&view.letters[1]).is_empty());
        view.letters[0].inputs.empfaenger.clear();
        assert!(
            view.letter_errors(&view.letters[0])
                .contains(&"Der Empfänger fehlt.".to_owned())
        );
    }
}
