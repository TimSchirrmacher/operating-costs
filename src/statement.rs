//! Eine Abrechnung mit allem, was dazugehört: geladen, gerechnet und als Daten für die
//! Vorlage aufbereitet. Dazu das Erzeugen der Schreiben und das Eintragen einer neuen
//! Vorauszahlung in die Eingangskontrolle.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use tokio_postgres::GenericClient;

use crate::{
    calc::{self, Key, Outcome, Part},
    co2,
    date::Date,
    format::{euro, euro_en},
    formula,
    labor::{self, Kind, Labor},
    model::{
        self, ContractRow, CostRow, LetterRow, MeterRow, PositionRow, Property, Sender, SplitRow,
        Statement, TenancyRow, UnitRow, is_missing_access,
    },
    split::{self, Expansion, Known, Piece},
    store,
    web::{self, AppError, Shared},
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
    /// Unterpositionen direkt nach ihrer Sammelposition
    pub positions: Vec<PositionRow>,
    pub costs: Vec<CostRow>,
    /// Bescheide der Sammelpositionen
    pub splits: Vec<SplitRow>,
    /// Bekannte Aufteilungen der Belege von Sammelpositionen
    pub known: Vec<Known>,
    /// Sammelpositionen: werden nicht selbst verteilt, sondern ihre Belege aufgeteilt
    pub groups: BTreeSet<i32>,
    /// Belege der Rechnung mit den Anteilen der Unterpositionen
    pub expansion: Expansion,
    pub letters: Vec<LetterRow>,
    pub sender: Sender,
    /// Kosten und Ergebnis der Mieter schon mit dem CO₂-Anteil des Vermieters
    pub outcome: Outcome,
    /// Nur bei Objekten, in denen über Gas oder Öl abgerechnet wird
    pub co2_settings: Option<co2::Settings>,
    pub co2: Option<co2::Allocation>,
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
    pub splits: Vec<SplitRow>,
    pub known: Vec<Known>,
    pub meters: Vec<MeterRow>,
    pub readings: Vec<calc::Reading>,
    pub letters: Vec<LetterRow>,
    pub sender: Sender,
    pub co2_settings: Option<co2::Settings>,
}

impl View {
    pub async fn load(db: &impl GenericClient, statement_id: i32) -> Result<Self, AppError> {
        let statement = model::statement(db, statement_id).await?;
        let property = model::property(db, statement.property_id).await?;
        let units = model::units(db, property.id).await?;
        let contracts = model::contracts(db, &statement.unit_ids).await?;
        let tenancies = model::tenancies(db, statement.id).await?;
        let source = model::meter_source(db, property.id).await?;
        let splits = model::splits(db, property.id).await?;
        Ok(Self::compute(Data {
            tenancies,
            positions: model::positions(db, property.id).await?,
            costs: model::costs(db, property.id).await?,
            known: model::known_splits(db, property.id, &splits).await?,
            splits,
            meters: source.meters,
            readings: source.readings,
            letters: model::letters(db, statement.id).await?,
            sender: model::sender(db).await?,
            co2_settings: co2::settings(db, property.id).await?,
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
        order_positions(&mut data.positions);
        let groups = model::groups(&data.positions);
        let mut input_errors: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        let mut direct = BTreeMap::new();
        let mut prepayment_override = BTreeMap::new();
        for letter in &data.letters {
            let mut errors = Vec::new();
            for position in data
                .positions
                .iter()
                .filter(|p| p.key == Key::Direct && !groups.contains(&p.id))
            {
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
            for position in data
                .positions
                .iter()
                .filter(|p| p.key == Key::Direct && !groups.contains(&p.id))
            {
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
        let positions: Vec<calc::Position> = data
            .positions
            .iter()
            .filter(|p| !groups.contains(&p.id))
            .map(PositionRow::calc)
            .collect();
        let costs: Vec<calc::Cost> = data.costs.iter().map(CostRow::calc).collect();
        let expansion = split::expand(&costs, &model::parents(&data.positions), &data.known);
        let meters: Vec<calc::Meter> = data.meters.iter().map(MeterRow::calc).collect();
        let mut outcome = calc::calculate(&calc::Input {
            from: data.statement.from,
            to: data.statement.to,
            units: &included,
            contracts: &contracts,
            positions: &positions,
            costs: &expansion.costs,
            meters: &meters,
            readings: &data.readings,
            direct: &direct,
            vacancy_direct: &vacancy_direct,
            prepayment_override: &prepayment_override,
        });
        outcome.errors.extend(vacancy_errors);
        let (errors, warnings) = group_checks(&data, &groups, &expansion);
        outcome.errors.extend(errors);
        outcome.warnings.extend(warnings);
        let co2 = split_co2(&data, &included, &mut outcome);
        outcome.warnings.sort();
        outcome.warnings.dedup();
        Self {
            property: data.property,
            units: data.units,
            statement: data.statement,
            contracts: data.contracts,
            tenancies: data.tenancies,
            positions: data.positions,
            costs: data.costs,
            splits: data.splits,
            known: data.known,
            groups,
            expansion,
            letters: data.letters,
            sender: data.sender,
            outcome,
            co2_settings: data.co2_settings,
            co2,
            input_errors,
        }
    }

    pub fn position(&self, id: i32) -> Option<&PositionRow> {
        self.positions.iter().find(|p| p.id == id)
    }

    /// Sammelposition einer Unterposition
    pub fn group_of(&self, position: &PositionRow) -> Option<&PositionRow> {
        position
            .parent_id
            .filter(|id| self.groups.contains(id))
            .and_then(|id| self.position(id))
    }

    /// Unterpositionen einer Sammelposition
    pub fn children(&self, group_id: i32) -> impl Iterator<Item = &PositionRow> {
        self.positions
            .iter()
            .filter(move |p| p.parent_id == Some(group_id))
    }

    /// Nicht umgelegter Teil der Belege einer Sammelposition im Zeitraum: was ihren
    /// Unterpositionen zur Summe fehlt
    pub fn unallocated(&self, group_id: i32) -> i64 {
        let period = (self.statement.from, self.statement.to);
        let micro: i128 = self
            .expansion
            .unallocated
            .iter()
            .filter(|piece| piece.group_id == group_id)
            .map(|piece| calc::prorate_micro(&piece.cost(), period))
            .sum();
        calc::cents(micro)
    }

    /// Beleg zu einem Anteil der Rechnung: ein eigener oder der Anteil an einem Beleg der
    /// Sammelposition
    pub fn receipt(&self, cost_id: i32) -> Option<(&CostRow, Option<&Piece>)> {
        match self.expansion.pieces.get(&cost_id) {
            Some(piece) => Some((
                self.costs.iter().find(|c| c.id == piece.cost_id)?,
                Some(piece),
            )),
            None => Some((self.costs.iter().find(|c| c.id == cost_id)?, None)),
        }
    }

    /// Text eines Belegs im Schreiben; beim Anteil an einem Beleg der Sammelposition mit dem
    /// Bescheid
    pub fn receipt_text(&self, cost: &CostRow, piece: Option<&Piece>, language: &str) -> String {
        let Some(piece) = piece else {
            return cost.note.clone();
        };
        let origin = if cost.note.trim().is_empty() {
            self.position(cost.position_id)
                .map_or_else(String::new, |p| p.name.clone())
        } else {
            cost.note.trim().to_owned()
        };
        let title = self
            .splits
            .iter()
            .find(|s| Some(s.id) == piece.notice_id)
            .map_or("", |s| s.title.trim());
        match (language, title.is_empty()) {
            ("en", true) => format!("{origin}, share per assessment notice"),
            ("en", false) => format!("{origin}, share per {title}"),
            (_, true) => format!("{origin}, Anteil laut Bescheid"),
            (_, false) => format!("{origin}, Anteil laut {title}"),
        }
    }

    /// Arbeitskosten einer Kostenposition im Zeitraum, für eine Einordnung und einen Anteil, die
    /// noch nicht gespeichert sein müssen
    pub fn labor(&self, position: &PositionRow, kind: Kind) -> Labor {
        let Some(total) = self.outcome.total(position.id) else {
            return Labor::default();
        };
        labor::labor(kind, position.labor_percent, total, |cost_id| {
            match self.receipt(cost_id) {
                // Der Anteil an einem Beleg der Sammelposition hat keine eigene Angabe
                Some((cost, None)) => (cost.id, cost.labor.map(|labor| (labor, cost.amount))),
                Some((cost, Some(_))) => (cost.id, None),
                None => (cost_id, None),
            }
        })
    }

    /// Steuerbescheinigung nach § 35a EStG für ein Mietverhältnis, leer ohne begünstigte Kosten
    fn certificate(&self, part: &Part) -> Option<Value> {
        let group = |kind: Kind| -> (Vec<Value>, i64) {
            let mut sum = 0;
            let rows = self
                .positions
                .iter()
                .filter(|position| position.labor_kind == Some(kind))
                .filter_map(|position| {
                    let billed = self.outcome.total(position.id)?.billed();
                    let share = part.line(position.id)?.share;
                    let labor = self.labor(position, kind).amount;
                    let own = labor::part_of(share, labor, billed);
                    sum += own;
                    (own != 0).then(|| {
                        json!({
                            "name": position.name,
                            "gesamt": billed,
                            "material": billed - labor,
                            "arbeit": labor,
                            "anteil": own,
                        })
                    })
                })
                .collect();
            (rows, sum)
        };
        let (household, household_sum) = group(Kind::Household);
        let (craft, craft_sum) = group(Kind::Craft);
        if household.is_empty() && craft.is_empty() {
            return None;
        }
        Some(json!({
            "haushaltsnah": household,
            "haushaltsnah_summe": household_sum,
            "handwerker": craft,
            "handwerker_summe": craft_sum,
        }))
    }

    /// Aufteilung der CO₂-Kosten für ein Mietverhältnis mit allem, was § 7 Abs. 3 CO2KostAufG
    /// im Schreiben verlangt
    fn co2_part(&self, part: &Part) -> Option<Value> {
        let (settings, co2) = (self.co2_settings.as_ref()?, self.co2.as_ref()?);
        let share = co2.shares.get(&part.contract_id?)?;
        Some(json!({
            "brennstoff": settings.fuel,
            "wohngebaeude": settings.residential,
            "beschraenkung": settings.restriction.code(),
            "emissionen": co2.emissions,
            "flaeche": co2.area,
            "je_flaeche": co2.specific * 10,
            "stufe_von": co2.tier.map(|(from, _)| from),
            "stufe_bis": co2.tier.and_then(|(_, to)| to),
            "gekuerzt": co2.shortened,
            "prozent_vermieter": co2.rate,
            "prozent_mieter": labor::WHOLE - co2.rate,
            "kosten": co2.cost,
            "vermieter": co2.landlord,
            "heizkosten": self.position(co2.position_id).map(|p| p.name.clone()),
            "anteil": share.cost,
            "anteil_vermieter": share.landlord,
            "anteil_mieter": share.cost - share.landlord,
            // Abzüge in der Tabelle der Kosten
            "abzug_gesamt": -co2.landlord,
            "abzug": -share.landlord,
        }))
    }

    /// Ein erzeugtes Schreiben sähe heute anders aus. Neue Angaben, die es damals noch nicht gab,
    /// zählen nur, wenn sie das Schreiben ändern.
    pub fn is_stale(&self, letter: &LetterRow) -> bool {
        letter.context.as_ref().is_some_and(|context| {
            self.letter_errors(letter).is_empty()
                && self.brief(letter).ok() != context.get("brief").cloned().map(complete)
        })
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
            .ok_or_else(|| format!("„{text}“ ist kein Monat (MM/JJJJ) für die neue Vorauszahlung."))
    }

    /// Vorauszahlung vor der Änderung im Monat `from`. Nach dem Eintragen in die
    /// Eingangskontrolle gilt ab `from` schon die neue.
    fn prepayment_before(&self, contract_id: i32, from: Date) -> Option<i64> {
        let calc = &self.contract(contract_id)?.calc;
        calc.amount_at(from.add_months(-1))
            .or_else(|| calc.amount_at(from))
            .map(|amount| amount.prepayment)
    }

    /// Neue Vorauszahlung für die Eingangskontrolle: die im erzeugten Schreiben angekündigte,
    /// vor dem Erzeugen die festgelegte
    pub fn announced(&self, letter: &LetterRow) -> Option<Adjustment> {
        if letter.generated.is_none() {
            return self.adjustment(letter).ok().flatten();
        }
        let from = letter.new_from?;
        Some(Adjustment {
            old: self
                .prepayment_before(letter.contract_id, from)
                .unwrap_or(0),
            new: letter.new_prepayment?,
            from,
            suggested: false,
        })
    }

    /// Steht die neue Vorauszahlung schon in der Eingangskontrolle?
    pub fn is_recorded(&self, letter: &LetterRow) -> bool {
        (letter.generated.is_some() && letter.recorded)
            || self.announced(letter).is_some_and(|adjustment| {
                self.contract(letter.contract_id)
                    .and_then(|contract| contract.calc.amount_at(adjustment.from))
                    .is_some_and(|amount| amount.prepayment == adjustment.new)
            })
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
        let Some(current) = self.prepayment_before(letter.contract_id, from) else {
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
        let mut started = BTreeSet::new();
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
                    let (cost, piece) = self.receipt(prorated.cost_id)?;
                    let (from, to, amount) = match piece {
                        Some(piece) => (
                            piece.from,
                            piece.to,
                            i64::try_from((piece.micro + calc::MICRO / 2).div_euclid(calc::MICRO))
                                .unwrap_or(0),
                        ),
                        None => (cost.from, cost.to, cost.amount),
                    };
                    Some(json!({
                        "text": self.receipt_text(cost, piece, language),
                        "von": from.iso(),
                        "bis": to.iso(),
                        "betrag": amount,
                        "tage": prorated.days,
                        "tage_gesamt": prorated.service_days,
                        "im_zeitraum": prorated.amount,
                    }))
                })
                .collect();
            // Sammelposition mit der Summe aller Unterpositionen, nur für eigene Vorlagen: Die
            // mitgelieferten führen allein die Unterpositionen auf
            let group = self.group_of(position).map(|group| {
                let (mut cost, mut share) = (0, 0);
                for child in self.children(group.id) {
                    cost += self.outcome.total(child.id).map_or(0, calc::Total::billed);
                    share += part.line(child.id).map_or(0, |l| l.share);
                }
                (group.name.as_str(), started.insert(group.id), cost, share)
            });
            posten.push(json!({
                "gruppe": group.map(|g| g.0),
                "gruppe_anfang": group.is_some_and(|g| g.1),
                "gruppe_gesamt": group.map(|g| g.2),
                "gruppe_anteil": group.map(|g| g.3),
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
        let (hinweis, nachzahlung, guthaben, gruss) = self
            .statement
            .settings
            .texts(language, letter.inputs.tone());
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
            "ansprache": letter.inputs.tone().code(),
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
            "gruppen": started
                .iter()
                .filter_map(|id| self.position(*id))
                .map(|group| group.name.clone())
                .collect::<Vec<_>>(),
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
            "co2": self.co2_part(part),
            "bescheinigung": self
                .certificate(part)
                .filter(|_| self.statement.settings.bescheinigung == "ja"),
        }))
    }
}

/// Teilt die CO₂-Kosten auf und zieht den Anteil des Vermieters von den Kosten der Mieter ab. Den
/// Leerstand trägt er ohnehin.
fn split_co2(data: &Data, units: &[calc::Unit], outcome: &mut Outcome) -> Option<co2::Allocation> {
    let settings = data.co2_settings.as_ref()?;
    let statement = &data.statement;
    if statement.from.year < co2::FIRST_YEAR {
        return None;
    }
    match statement.co2.stand.as_str() {
        "ja" => {}
        "messdienst" => return None,
        _ => {
            if data.letters.iter().any(|letter| !letter.is_sent()) {
                outcome.warnings.push(
                    "Die CO₂-Kosten sind noch nicht aufgeteilt. Fehlt die Aufteilung im Schreiben, \
                     dürfen die Mieter ihre Heizkosten um 3 % kürzen (§ 7 Abs. 4 CO2KostAufG)."
                        .into(),
                );
            }
            return None;
        }
    }
    let allocation = co2::allocate(
        settings,
        &statement.co2,
        &data.positions,
        outcome,
        (statement.from, statement.to),
        units.iter().filter_map(|unit| unit.area).sum(),
    );
    match allocation {
        Ok(allocation) => {
            for part in &mut outcome.parts {
                let share = part
                    .contract_id
                    .and_then(|contract| allocation.shares.get(&contract));
                if let Some(share) = share {
                    part.cost -= share.landlord;
                    part.balance += share.landlord;
                }
            }
            Some(allocation)
        }
        Err(errors) => {
            outcome.errors.extend(errors);
            None
        }
    }
}

/// Unterpositionen direkt nach ihrer Sammelposition, sonst nach Reihenfolge und Name
fn order_positions(positions: &mut [PositionRow]) {
    let lookup: BTreeMap<i32, (i32, String)> = positions
        .iter()
        .map(|p| (p.id, (p.sort, p.name.clone())))
        .collect();
    positions.sort_by_cached_key(|p| {
        let group = p.parent_id.and_then(|id| lookup.get(&id));
        let (sort, name) = group.cloned().unwrap_or((p.sort, p.name.clone()));
        (sort, name, group.is_some(), p.sort, p.name.clone())
    });
}

/// Fehler und Hinweise zu Sammelpositionen: Belege ohne Aufteilung, Unterpositionen mit eigenen
/// Belegen und Anteilen im selben Zeitraum
fn group_checks(
    data: &Data,
    groups: &BTreeSet<i32>,
    expansion: &Expansion,
) -> (Vec<String>, Vec<String>) {
    let period = (data.statement.from, data.statement.to);
    let inside = |from: Date, to: Date| calc::prorate(1, (from, to), period).0 > 0;
    let name = |id: i32| {
        data.positions
            .iter()
            .find(|p| p.id == id)
            .map_or_else(String::new, |p| p.name.clone())
    };
    let errors = expansion
        .missing
        .iter()
        .filter(|c| inside(c.from, c.to))
        .map(|cost| {
            format!(
                "{}: Der Beleg vom {} bis {} über {} ist noch nicht auf die Unterpositionen \
                 aufgeteilt. Bitte beim Beleg die Beträge eintragen oder bei der \
                 Kostenposition den Bescheid hochladen und speichern.",
                name(cost.position_id),
                cost.from,
                cost.to,
                euro(calc::cents(cost.micro))
            )
        })
        .collect();
    let mut warnings = Vec::new();
    for child in data.positions.iter().filter(|p| p.parent_id.is_some()) {
        let Some(group) = child.parent_id.filter(|id| groups.contains(id)) else {
            continue;
        };
        let own = data
            .costs
            .iter()
            .any(|c| c.position_id == child.id && inside(c.from, c.to));
        let shared = expansion
            .pieces
            .values()
            .any(|p| p.position_id == Some(child.id) && inside(p.from, p.to));
        if own && shared {
            warnings.push(format!(
                "{}: Es gibt eigene Belege und einen Anteil an {} im Zeitraum. Bitte prüfen, ob \
                 Kosten doppelt zählen.",
                child.name,
                name(group)
            ));
        }
    }
    (errors, warnings)
}

/// Ergänzt die gespeicherten Daten eines früher erzeugten Schreibens um Felder, die es damals
/// noch nicht gab (etwa die Sammelpositionen). Die Vorlagen brechen bei fehlenden Werten ab.
/// Vorhandene Werte bleiben, wie sie beim Erzeugen waren.
pub fn complete(mut brief: Value) -> Value {
    fn fill(target: &mut Value, defaults: &Value) {
        let (Some(target), Some(defaults)) = (target.as_object_mut(), defaults.as_object()) else {
            return;
        };
        for (key, value) in defaults {
            match target.get_mut(key) {
                Some(present) => fill(present, value),
                None => {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
    }
    fn items<'a>(value: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
        value
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
    }

    fill(
        &mut brief,
        &json!({
            "sprache": "de", "ansprache": "sie", "datum": null, "empfaenger": "", "anrede": "", "gruss": "",
            "mieter": "", "einheit": "",
            "objekt": { "name": "", "anschrift": "" },
            "zeitraum": { "von": null, "bis": null, "tage": null },
            "mietzeit": { "von": null, "bis": null, "tage": null, "anteilig": false },
            "posten": [], "gruppen": [], "schluessel_arten": [],
            "kosten": 0,
            "vorauszahlungen": { "betrag": 0, "aufstellung": "", "abweichend": false },
            "ergebnis": 0, "nachzahlung": false, "guthaben": false, "betrag": 0,
            "zahlung": "", "anpassung": null, "hinweis": "", "zusatz": "",
            "einzelbelege": false, "co2": null, "bescheinigung": null,
        }),
    );
    let posten = json!({
        "gruppe": null, "gruppe_anfang": false, "gruppe_gesamt": null, "gruppe_anteil": null,
        "name": "", "art": "", "schluessel": "", "zeitanteilig": false,
        "menge_gesamt": null, "menge_anteil": null, "mengeneinheit": "",
        "gesamt": 0, "anteil": 0, "belege": [],
    });
    let beleg = json!({
        "text": "", "von": null, "bis": null, "betrag": 0, "tage": null, "tage_gesamt": null,
        "im_zeitraum": 0,
    });
    for item in items(&mut brief, "posten") {
        fill(item, &posten);
        for receipt in items(item, "belege") {
            fill(receipt, &beleg);
        }
    }
    brief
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
    let file = store::name(
        web::FOLDER,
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
    if let Some(adjustment) = adjustment.as_ref().filter(|_| letter.inputs.records()) {
        match record(&*tx, letter.id, letter.contract_id, adjustment).await? {
            Ok(text) => notice.push_str(&format!(" {text}")),
            Err(message) => return Ok(Err(vec![message])),
        }
    }
    // Am Entwurf im Postfach hängt noch das alte PDF
    crate::mail::discard_letter(&*tx, letter.id).await?;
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
            parent_id: None,
            labor_kind: None,
            labor_percent: None,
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
            mailed_on: String::new(),
            mailed_to: String::new(),
            posted_on: None,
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
                informal: false,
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
            labor: None,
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
                sold_on: None,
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
                co2: co2::Input {
                    stand: "ja".into(),
                    emissionen: "4100".into(),
                    kosten: "268,35".into(),
                    flaeche: String::new(),
                },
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
                PositionRow {
                    labor_kind: Some(Kind::Household),
                    ..position(8, "Gartenpflege", Key::Area, 10)
                },
                PositionRow {
                    labor_kind: Some(Kind::Craft),
                    ..position(9, "Schornsteinfeger", Key::Units, 12)
                },
                // Sammelposition mit zwei Unterpositionen
                position(5, "Grundbesitzabgaben", Key::Area, 1),
                PositionRow {
                    parent_id: Some(5),
                    ..position(6, "Straßenreinigung", Key::Area, 8)
                },
                PositionRow {
                    parent_id: Some(5),
                    ..position(7, "Niederschlagswasser", Key::Area, 3)
                },
            ],
            costs: vec![
                cost(1, 2, 70_264, "2025-06-01", "2026-05-31"),
                cost(2, 3, 87_572, "2025-01-01", "2026-12-31"),
                cost(3, 4, 46_152, "2025-06-01", "2026-05-31"),
                cost(4, 5, 3_000, "2025-06-01", "2025-11-30"),
                cost(5, 5, 3_000, "2025-12-01", "2026-05-31"),
                cost(6, 8, 24_000, "2025-06-01", "2026-05-31"),
                CostRow {
                    labor: Some(6_120),
                    ..cost(7, 9, 7_830, "2025-06-01", "2026-05-31")
                },
            ],
            splits: vec![SplitRow {
                id: 1,
                position_id: 5,
                title: "Bescheid 2025".into(),
                from: d("2025-01-01"),
                to: Some(d("2025-12-31")),
                total: Some(3_000),
                file: String::new(),
                file_name: String::new(),
                preview: String::new(),
                recognized: String::new(),
                content: model::Content::default(),
                confirmed: true,
                scanning: false,
                scan_note: String::new(),
            }],
            // Beleg 5 über dieselbe Summe übernimmt die Aufteilung
            known: vec![Known {
                group: 5,
                amount: 3_000,
                date: d("2025-06-01"),
                cost_id: Some(4),
                notice_id: Some(1),
                shares: vec![(6, 1_000 * calc::MICRO), (7, 1_750 * calc::MICRO)],
            }],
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
            co2_settings: Some(co2::Settings {
                fuel: "gas".into(),
                residential: true,
                restriction: co2::Restriction::None,
                position_id: Some(1),
            }),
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

    /// Vor dem Erzeugen gilt die festgelegte Vorauszahlung, danach die im Schreiben genannte
    #[test]
    fn announces_what_the_letter_says() {
        let mut view = sample::view();
        let mut letter = view.letters[0].clone();
        letter.generated = None;
        letter.inputs.anpassung = "betrag".into();
        letter.inputs.neue_vorauszahlung = "333".into();
        let planned = view.announced(&letter).unwrap();
        assert_eq!(planned.new, 33_300);
        assert!(!view.is_recorded(&letter));

        letter.generated = Some("10.07.2025 12:00".into());
        letter.new_prepayment = Some(31_000);
        letter.new_from = Some(planned.from);
        let announced = view.announced(&letter).unwrap();
        assert_eq!((announced.old, announced.new), (planned.old, 31_000));
        assert!(!view.is_recorded(&letter));

        // Von Hand oder von hier eingetragen
        let contract = view
            .contracts
            .iter_mut()
            .find(|c| c.calc.id == letter.contract_id)
            .unwrap();
        contract.calc.amounts.push(calc::Amount {
            from: planned.from,
            prepayment: 31_000,
        });
        assert!(view.is_recorded(&letter));
        assert_eq!(view.announced(&letter).unwrap().old, planned.old);

        letter.new_prepayment = None;
        letter.new_from = None;
        assert!(view.announced(&letter).is_none());
    }

    /// Schreiben aus der Zeit vor den Sammelpositionen im Gesamt-PDF
    #[test]
    fn renders_letters_stored_by_older_versions() {
        let current = sample::document().unwrap();
        let mut old = current.clone();
        for brief in old["briefe"].as_array_mut().unwrap() {
            let brief = brief.as_object_mut().unwrap();
            for key in ["gruppen", "co2", "bescheinigung"] {
                brief.remove(key);
            }
            brief["einzelbelege"] = true.into();
            for item in brief["posten"].as_array_mut().unwrap() {
                let item = item.as_object_mut().unwrap();
                item.retain(|key, _| !key.starts_with("gruppe"));
            }
        }
        let templates =
            common::tex::Templates::new("/nicht/vorhanden".into(), &crate::tex::TEMPLATES);
        assert!(templates.render("rahmen.tex", &old, None).is_err());
        for brief in old["briefe"].as_array_mut().unwrap() {
            *brief = complete(brief.take());
        }
        let tex = templates.render("rahmen.tex", &old, None).unwrap();
        assert!(tex.contains("\nStraßenreinigung & "));

        // Vollständige Daten ändern sich nicht, sonst fehlt hier ein neues Feld
        for brief in current["briefe"].as_array().unwrap() {
            assert_eq!(&complete(brief.clone()), brief);
        }
        // Jedes Feld der Vorlagen hat einen Vorgabewert
        let empty = complete(json!({ "posten": [{ "belege": [{}] }] }));
        let first = &current["briefe"][0];
        for (part, defaults) in [
            (first, &empty),
            (&first["posten"][0], &empty["posten"][0]),
            (
                &first["posten"][4]["belege"][0],
                &empty["posten"][0]["belege"][0],
            ),
        ] {
            for key in part.as_object().unwrap().keys() {
                assert!(defaults.get(key).is_some(), "Vorgabe für {key} fehlt");
            }
        }
    }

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

    #[test]
    fn splits_the_costs_of_a_group() {
        let view = sample::view();
        // Belege der Sammelposition: 60 €, davon 5 € nicht umgelegt
        let total = |id: i32| view.outcome.total(id).map(calc::Total::billed);
        assert_eq!(total(5), None);
        assert_eq!(total(6), Some(2_000));
        assert_eq!(total(7), Some(3_500));
        assert_eq!(view.unallocated(5), 500);
        let first = view.brief(&view.letters[0]).unwrap();
        let posten = first["posten"].as_array().unwrap();
        let names: Vec<&str> = posten.iter().filter_map(|p| p["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                "Heizungskosten",
                "Wasser",
                "Grundsteuer",
                "Müll",
                "Straßenreinigung",
                "Niederschlagswasser",
                "Gartenpflege",
                "Schornsteinfeger"
            ]
        );
        assert_eq!(posten[4]["gruppe"], "Grundbesitzabgaben");
        assert_eq!(posten[4]["gruppe_anfang"], true);
        assert_eq!(posten[5]["gruppe_anfang"], false);
        assert_eq!(posten[4]["gruppe_gesamt"], 5_500);
        assert_eq!(posten[3]["gruppe"], Value::Null);
        let share = posten[4]["anteil"].as_i64().unwrap() + posten[5]["anteil"].as_i64().unwrap();
        assert_eq!(posten[4]["gruppe_anteil"].as_i64(), Some(share));
        assert_eq!(
            posten[4]["belege"][0]["text"],
            "Beleg 4 – Abschlag_1, Anteil laut Bescheid 2025"
        );
        assert_eq!(posten[4]["belege"][0]["betrag"], 1_000);
    }

    #[test]
    fn reports_costs_without_a_split() {
        let mut view = sample::view();
        view.costs[4].amount = 3_001;
        let view = View::compute(Data {
            property: view.property,
            units: view.units,
            statement: view.statement,
            contracts: view.contracts,
            tenancies: view.tenancies,
            positions: view.positions,
            costs: view.costs,
            splits: view.splits,
            known: view.known,
            meters: Vec::new(),
            readings: Vec::new(),
            letters: view.letters,
            sender: view.sender,
            co2_settings: view.co2_settings,
        });
        assert!(
            view.outcome
                .errors
                .iter()
                .any(|e| e.starts_with("Grundbesitzabgaben:") && e.contains("30,01")),
            "{:?}",
            view.outcome.errors
        );
    }

    /// Rendert die mitgelieferten Vorlagen mit den Beispieldaten. Mit `TEX_OUT=<Datei>`
    /// landet das LaTeX dort, etwa für einen Probelauf mit latex-builder.
    #[test]
    fn renders_the_builtin_templates() {
        let templates =
            common::tex::Templates::new("/nicht/vorhanden".into(), &crate::tex::TEMPLATES);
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
        // Nur die Unterpositionen, nicht die Sammelposition
        assert!(tex.contains("\nStraßenreinigung & "), "{tex}");
        assert!(tex.contains("\nNiederschlagswasser & "), "{tex}");
        assert!(!tex.contains("Grundbesitzabgaben"), "{tex}");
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
