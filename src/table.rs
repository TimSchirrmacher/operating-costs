//! Tabelle der Fälligkeiten in einem Bescheid: je Termin eine Spalte, je Abgabe eine Zeile, dazu
//! Summen. Jede Spalte ist eine Rate und damit ein Beleg.
//!
//! Die Texterkennung verliest einzelne Zellen. Darum zählen alle Durchläufe (das Bild wird in
//! mehreren Größen gelesen) je Zelle als Stimme, und die Summen der Zeilen und Spalten
//! entscheiden: Geht eine Zeile nicht auf, gilt die andere Lesart, mit der sie aufgeht, oder der
//! Betrag, der in Zeile und Spalte gleichermaßen fehlt.

use std::collections::{BTreeMap, BTreeSet};

use common::{
    reading::{last_amount, normalize, repair},
    scan::{Cell, Passes, Reader, Scan},
};

use crate::{bescheid, date::Date, split};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    /// Fälligkeit
    pub due: Option<Date>,
    /// Summe der Spalte in Cent
    pub total: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    /// Cent je Spalte
    pub amounts: Vec<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    /// Alle Summen gehen auf
    pub consistent: bool,
}

/// Datum einer Zelle: "15.02.25", "15.11 .25", "15022025"
fn date(text: &str) -> Option<Date> {
    if text.chars().any(char::is_alphabetic) {
        return None;
    }
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if !matches!(digits.len(), 6 | 8) || !text.contains('.') {
        return None;
    }
    let number = |range: std::ops::Range<usize>| digits[range].parse::<u32>().ok();
    let year = i32::try_from(number(4..digits.len())?).ok()?;
    let year = if digits.len() == 6 { 2000 + year } else { year };
    (1990..2100)
        .contains(&year)
        .then(|| Date::new(year, number(2..4)?, number(0..2)?))
        .flatten()
}

/// Termine in einer Textzeile, auch zusammengeklebte: "15.02.2515.05.25"
fn dates_in(row: &str) -> usize {
    let bytes = row.as_bytes();
    let mut count = 0;
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let matches =
            bytes[at..at + 8]
                .iter()
                .zip(b"00.00.00")
                .all(|(byte, pattern)| match pattern {
                    b'0' => byte.is_ascii_digit(),
                    other => byte == other,
                });
        if matches {
            count += 1;
            at += 8;
        } else {
            at += 1;
        }
    }
    count
}

/// Lohnt es sich, die Seite Zelle für Zelle zu lesen?
fn is_likely(rows: &[String]) -> bool {
    rows.iter().any(|row| dates_in(row) >= 2)
}

/// So werden Bescheide gelesen: Eine Tabelle der Fälligkeiten nutzt alle Durchläufe, bis ihre
/// Summen aufgehen.
pub fn reader() -> Reader {
    Reader {
        judge: bescheid::badness,
        is_table: is_likely,
        is_settled: |passes| best(passes).is_none_or(|table| table.consistent),
    }
}

/// Die Tabelle eines gelesenen Bescheids
pub fn of_scan(scan: &Scan) -> Option<Table> {
    if scan.from_text {
        from_text(&scan.rows)
    } else {
        best(&scan.passes)
    }
}

/// Die erste Seite, deren Tabelle aufgeht, sonst die erste mit einer Tabelle
fn best(passes: &Passes) -> Option<Table> {
    let tables: Vec<Table> = passes.iter().filter_map(|pass| from_cells(pass)).collect();
    tables
        .iter()
        .find(|table| table.consistent)
        .or(tables.first())
        .cloned()
}

fn is_sum(label: &str) -> bool {
    let text: String = normalize(label).into_iter().collect();
    ["summe", "gesamt", "zuzahlen"]
        .iter()
        .any(|word| text.starts_with(word))
}

/// Mögliche Beträge einer Zelle mit ihrem Gewicht. Das Euro-Zeichen liest die Erkennung oft als
/// Ziffer oder Buchstaben, das Komma als Punkt oder gar nicht.
fn amounts(text: &str) -> Vec<(i64, u32)> {
    let Some(start) = text.find(|c: char| c.is_ascii_digit()) else {
        return Vec::new();
    };
    // Gruppen von Ziffern, getrennt durch ein Trennzeichen
    let mut groups: Vec<String> = vec![String::new()];
    for c in text[start..].chars() {
        if c.is_ascii_digit() {
            if let Some(last) = groups.last_mut() {
                last.push(c);
            }
        } else if ".,' ".contains(c) {
            if groups.last().is_some_and(|group| !group.is_empty()) {
                groups.push(String::new());
            }
        } else if c == '/' {
            // Telefonnummer oder Aktenzeichen
            return Vec::new();
        } else {
            break;
        }
    }
    groups.retain(|group| !group.is_empty());
    let cents = |euros: &str, cents: &str| -> Option<i64> {
        (euros.len() <= 7).then_some(())?;
        Some(euros.parse::<i64>().ok()? * 100 + cents.parse::<i64>().ok()?)
    };
    let mut found = Vec::new();
    // Tausender: "2.536.75"
    let mut euros = groups[0].clone();
    let mut next = 1;
    while next + 1 < groups.len() && groups[next].len() == 3 && euros.len() <= 3 * next {
        euros.push_str(&groups[next]);
        next += 1;
    }
    match groups.get(next) {
        Some(fraction) if fraction.len() == 2 => {
            found.extend(cents(&euros, fraction).map(|value| (value, 4)));
        }
        // Euro-Zeichen als Ziffer: "229.396"
        Some(fraction) if fraction.len() == 3 => {
            found.extend(cents(&euros, &fraction[..2]).map(|value| (value, 3)));
        }
        Some(_) => {}
        // Ohne Komma: "22939", "47586"
        None if (4..=8).contains(&euros.len()) => {
            let (whole, fraction) = euros.split_at(euros.len() - 2);
            found.extend(cents(whole, fraction).map(|value| (value, 1)));
            let shorter = &euros[..euros.len() - 1];
            let (whole, fraction) = shorter.split_at(shorter.len() - 2);
            found.extend(cents(whole, fraction).map(|value| (value, 1)));
        }
        None => {}
    }
    found
}

/// Lesarten einer Zelle, die mit den meisten Stimmen zuerst
type Votes = Vec<i64>;

fn ranked(votes: &BTreeMap<i64, u32>) -> Votes {
    let mut list: Vec<(u32, i64)> = votes.iter().map(|(value, n)| (*n, *value)).collect();
    list.sort_by_key(|(n, value)| (std::cmp::Reverse(*n), *value));
    list.into_iter().map(|(_, value)| value).collect()
}

/// Beträge mit Summen: die letzte Zeile und die letzte Spalte sind die Summen, wenn es sie gibt
struct Grid {
    votes: Vec<Vec<Votes>>,
    values: Vec<Vec<Option<i64>>>,
    has_row_sums: bool,
    has_column_sums: bool,
}

impl Grid {
    fn new(votes: Vec<Vec<Votes>>, has_row_sums: bool, has_column_sums: bool) -> Self {
        let values = votes
            .iter()
            .map(|row| row.iter().map(|cell| cell.first().copied()).collect())
            .collect();
        Self {
            votes,
            values,
            has_row_sums,
            has_column_sums,
        }
    }

    fn height(&self) -> usize {
        self.values.len()
    }

    fn width(&self) -> usize {
        self.values.first().map_or(0, Vec::len)
    }

    /// Alle Zeilen und Spalten mit Summe, als Zellen mit der Summe am Ende
    fn lines(&self) -> Vec<Vec<(usize, usize)>> {
        let mut lines = Vec::new();
        if self.has_row_sums {
            lines.extend((0..self.height()).map(|r| (0..self.width()).map(|c| (r, c)).collect()));
        }
        if self.has_column_sums {
            lines.extend((0..self.width()).map(|c| (0..self.height()).map(|r| (r, c)).collect()));
        }
        lines
    }

    fn value(&self, (r, c): (usize, usize)) -> Option<i64> {
        self.values[r][c]
    }

    /// Was zur Summe fehlt, `None` mit ungelesenen Zellen
    fn gap(&self, line: &[(usize, usize)]) -> Option<i64> {
        let (sum, parts) = line.split_last()?;
        let mut total = 0;
        for cell in parts {
            total += self.value(*cell)?;
        }
        Some(self.value(*sum)? - total)
    }

    fn open(&self) -> usize {
        self.lines()
            .iter()
            .filter(|line| self.gap(line) != Some(0))
            .count()
    }

    /// Der Wert, mit dem die Zeile oder Spalte aufgeht, wenn nur diese Zelle falsch ist
    fn needed(&self, line: &[(usize, usize)], cell: (usize, usize)) -> Option<i64> {
        let (sum, parts) = line.split_last()?;
        let mut total = 0;
        for part in parts.iter().filter(|part| **part != cell) {
            total += self.value(*part)?;
        }
        let value = if cell == *sum {
            total
        } else {
            self.value(*sum)? - total
        };
        (value >= 0).then_some(value)
    }

    /// Lesarten einer Zelle mit ihrem Abschlag: die eigenen, dann die der übrigen Raten
    /// derselben Zeile. Raten sind meist gleich hoch.
    fn candidates(&self, r: usize, c: usize, parts: usize) -> Vec<(i64, usize)> {
        let own = &self.votes[r][c];
        let mut list: Vec<(i64, usize)> = own.iter().copied().zip(0..).take(4).collect();
        for other in self.votes[r][..parts]
            .iter()
            .filter_map(|votes| votes.first())
        {
            if list.len() < 7 && !list.iter().any(|(value, _)| value == other) {
                list.push((*other, 4));
            }
        }
        list
    }

    /// Setzt eine Zeile mit mehreren verlesenen Zellen aus den Lesarten zusammen, die ihre
    /// Summe ergeben, die mit dem kleinsten Abschlag
    fn compose_rows(&mut self) {
        let parts = self.width().saturating_sub(1);
        if !self.has_row_sums || parts > 12 {
            return;
        }
        for r in 0..self.height() {
            let line: Vec<(usize, usize)> = (0..=parts).map(|c| (r, c)).collect();
            if self.gap(&line) == Some(0) {
                continue;
            }
            let Some(sum) = self.value((r, parts)) else {
                continue;
            };
            // Zwischensummen mit dem kleinsten Abschlag, Spalte für Spalte
            let mut reached: BTreeMap<i64, (usize, Vec<i64>)> =
                BTreeMap::from([(0, (0, Vec::new()))]);
            for c in 0..parts {
                let candidates = self.candidates(r, c, parts);
                let mut next: BTreeMap<i64, (usize, Vec<i64>)> = BTreeMap::new();
                for (total, (penalty, values)) in &reached {
                    for (value, extra) in &candidates {
                        let (total, penalty) = (total + value, penalty + extra);
                        if total > sum
                            || next.get(&total).is_some_and(|(least, _)| *least <= penalty)
                            || next.len() > 20_000
                        {
                            continue;
                        }
                        let mut values = values.clone();
                        values.push(*value);
                        next.insert(total, (penalty, values));
                    }
                }
                reached = next;
            }
            if let Some((_, values)) = reached.remove(&sum) {
                for (c, value) in values.into_iter().enumerate() {
                    self.values[r][c] = Some(value);
                }
            }
        }
    }

    /// Verbessert Zellen, solange dadurch mehr Zeilen und Spalten aufgehen
    fn solve(&mut self) {
        let lines = self.lines();
        loop {
            let before = self.open();
            if before == 0 {
                return;
            }
            // (offene Zeilen danach, nicht gelesener Wert, Zelle, Wert)
            let mut best: Option<(usize, bool, (usize, usize), i64)> = None;
            for line in &lines {
                if self.gap(line) == Some(0) {
                    continue;
                }
                for cell in line {
                    let Some(value) = self.needed(line, *cell) else {
                        continue;
                    };
                    let old = self.values[cell.0][cell.1].replace(value);
                    let after = self.open();
                    self.values[cell.0][cell.1] = old;
                    let invented = !self.votes[cell.0][cell.1].contains(&value);
                    // Ein nie gelesener Wert braucht zwei Summen als Zeugen oder eine leere Zelle
                    if after >= before || (invented && old.is_some() && before - after < 2) {
                        continue;
                    }
                    let candidate = (after, invented, *cell, value);
                    if best.is_none_or(|b| (after, invented) < (b.0, b.1)) {
                        best = Some(candidate);
                    }
                }
            }
            let Some((_, _, (r, c), value)) = best else {
                return;
            };
            self.values[r][c] = Some(value);
        }
    }
}

/// Baut die Tabelle aus Lesarten: `votes[Zeile][Spalte]`, ohne Summenzeile und -spalte, wenn es
/// sie nicht gibt
fn build(
    dues: Vec<Option<Date>>,
    labels: Vec<String>,
    votes: Vec<Vec<Votes>>,
    has_row_sums: bool,
    has_column_sums: bool,
) -> Option<Table> {
    let mut grid = Grid::new(votes, has_row_sums, has_column_sums);
    // Erst einzelne Zellen, dann ganze Zeilen, je nachdem, womit mehr aufgeht
    let mut composed = Grid::new(grid.votes.clone(), has_row_sums, has_column_sums);
    grid.solve();
    if grid.open() > 0 {
        composed.compose_rows();
        composed.solve();
        if composed.open() < grid.open() {
            grid = composed;
        }
    }
    let checked = has_row_sums || has_column_sums;
    let consistent = checked && grid.open() == 0;
    let count = dues.len();
    let parts = labels.len();
    let rows: Vec<Row> = labels
        .into_iter()
        .zip(&grid.values)
        .map(|(label, values)| Row {
            label,
            amounts: (0..count).map(|c| values[c].unwrap_or(0)).collect(),
        })
        .filter(|row| row.amounts.iter().any(|amount| *amount != 0))
        .collect();
    let columns = dues
        .into_iter()
        .enumerate()
        .map(|(c, due)| Column {
            due,
            total: has_column_sums
                .then(|| grid.values[parts][c])
                .flatten()
                .unwrap_or_else(|| rows.iter().map(|row| row.amounts[c]).sum()),
        })
        .collect();
    (!rows.is_empty()).then_some(Table {
        columns,
        rows,
        consistent,
    })
}

/// Termin im Kopf der Tabelle, `due` fehlt bei einem unlesbaren
#[derive(Clone, Debug)]
struct Head {
    x: f32,
    y: f32,
    height: f32,
    due: Option<Date>,
}

/// Rückt eine schiefe Seite gerade: Neigung aus den Terminen, sie stehen in einer Zeile
fn slope(header: &[Head]) -> f32 {
    match (header.first(), header.last()) {
        (Some(first), Some(last)) if last.x - first.x > 0.1 => {
            (last.y - first.y) / (last.x - first.x)
        }
        _ => 0.0,
    }
}

/// Zeile mit den meisten Terminen, von links nach rechts
fn header(cells: &[Cell]) -> Vec<Head> {
    let dates: Vec<Head> = cells
        .iter()
        .filter_map(|c| {
            Some(Head {
                x: c.x,
                y: c.y,
                height: c.height,
                due: Some(date(&c.text)?),
            })
        })
        .collect();
    let mut best: Vec<Head> = Vec::new();
    for anchor in &dates {
        let mut row: Vec<Head> = dates
            .iter()
            .filter(|c| {
                let reach = 0.8 * anchor.height + 0.03 * (c.x - anchor.x).abs();
                (c.y - anchor.y).abs() <= reach
            })
            .cloned()
            .collect();
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
        if row.len() > best.len() {
            best = row;
        }
    }
    best
}

/// Ergänzt Termine, die nur ein anderer Durchlauf oder keiner richtig liest ("15.71.25")
fn complete_header(header: &mut Vec<Head>, passes: &[Vec<Cell>]) {
    let slope = slope(header);
    let count = header.len() as f32;
    let top = header.iter().map(|h| h.y - slope * h.x).sum::<f32>() / count;
    let height = header.iter().map(|h| h.height).sum::<f32>() / count;
    let looks_like_date = |text: &str| {
        text.matches('.').count() >= 2
            && text.chars().filter(char::is_ascii_digit).count() >= 5
            && !text.chars().any(char::is_alphabetic)
    };
    let mut more: Vec<Head> = passes
        .iter()
        .flatten()
        .filter(|c| (c.y - slope * c.x - top).abs() < 0.8 * height && looks_like_date(&c.text))
        .map(|c| Head {
            x: c.x,
            y: c.y,
            height: c.height,
            due: date(&c.text),
        })
        .collect();
    more.sort_by_key(|h| h.due.is_none());
    for head in more {
        // so breit wie ein Termin: näher steht kein zweiter
        if header.iter().all(|h| (h.x - head.x).abs() > 4.0 * height) {
            header.push(head);
        }
    }
    header.sort_by(|a, b| a.x.total_cmp(&b.x));
    // Regelmäßige Termine: der fehlende liegt einen Abstand neben seinem Nachbarn
    let steps: Vec<i32> = header
        .windows(2)
        .filter_map(|pair| {
            let (a, b) = (pair[0].due?, pair[1].due?);
            Some(if a.day == b.day { a.months_until(b) } else { 0 })
        })
        .collect();
    let regular = steps
        .first()
        .copied()
        .filter(|step| *step > 0 && steps.iter().all(|other| other == step));
    if let Some(step) = regular {
        for index in 0..header.len() {
            if header[index].due.is_none() {
                header[index].due = index
                    .checked_sub(1)
                    .and_then(|before| header[before].due)
                    .map(|due| due.add_months(step))
                    .or_else(|| Some(header.get(index + 1)?.due?.add_months(-step)));
            }
        }
    }
}

/// Tabelle einer Seite aus den Zellen aller Durchläufe
pub fn from_cells(passes: &[Vec<Cell>]) -> Option<Table> {
    let (base, mut header) = passes
        .iter()
        .map(|pass| (pass, header(pass)))
        // bei gleich vielen Terminen der erste Durchlauf
        .rev()
        .max_by_key(|(_, header)| header.len())?;
    if header.len() < 2 {
        return None;
    }
    complete_header(&mut header, passes);
    let slope = slope(&header);
    let level = |cell: &Cell| cell.y - slope * cell.x;
    let top = header.iter().map(|h| h.y - slope * h.x).sum::<f32>() / header.len() as f32;
    let height = header.iter().map(|c| c.height).sum::<f32>() / header.len() as f32;
    let mut columns: Vec<f32> = header.iter().map(|c| c.x).collect();
    let spacing = columns
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(f32::MAX, f32::min);
    let left = columns[0] - 0.6 * spacing;
    let right = columns[columns.len() - 1];

    // Bezeichnungen links der Termine, untereinander bis zur ersten großen Lücke
    let mut names: Vec<(f32, Vec<&Cell>)> = Vec::new();
    let mut texts: Vec<&Cell> = base
        .iter()
        .filter(|c| c.x < left && level(c) > top + 0.5 * height)
        .collect();
    texts.sort_by(|a, b| level(a).total_cmp(&level(b)));
    for cell in texts {
        match names.last_mut() {
            Some((y, members)) if (level(cell) - *y).abs() < 0.7 * height => members.push(cell),
            _ => names.push((level(cell), vec![cell])),
        }
    }
    let label = |members: &[&Cell]| -> String {
        let mut members = members.to_vec();
        members.sort_by(|a, b| a.x.total_cmp(&b.x));
        let words: Vec<&str> = members
            .iter()
            .flat_map(|c| c.text.split_whitespace())
            .filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 2)
            .collect();
        repair(&words.join(" "))
    };
    let mut names: Vec<(f32, String)> = names
        .iter()
        .map(|(y, members)| (*y, label(members)))
        .filter(|(_, label)| !label.is_empty())
        .collect();
    let pitch = names
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .fold(names.first().map_or(0.0, |first| first.0 - top), f32::min)
        .max(height);

    // Zellen aller Durchläufe je Zeile
    let mut placed: Vec<Vec<&Cell>> = Vec::new();
    let nearest = |y: f32, names: &[(f32, String)]| -> Option<usize> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| ((name.0 - y).abs(), index))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .filter(|(distance, _)| *distance < 0.5 * pitch)
            .map(|(_, index)| index)
    };
    let numbers = |pass: &'_ [Cell]| -> Vec<usize> {
        pass.iter()
            .enumerate()
            .filter(|(_, c)| c.x >= left && level(c) > top + 0.5 * height)
            .map(|(index, _)| index)
            .collect()
    };
    // Die Tabelle endet mit der Summe oder der ersten Zeile ohne Betrag
    let mut end = 0;
    let mut has_column_sums = false;
    for (index, (_, name)) in names.iter().enumerate() {
        let filled = numbers(base).iter().any(|i| {
            let cell = &base[*i];
            nearest(level(cell), &names) == Some(index)
                && cell.x <= right + 0.5 * spacing
                && cell.text.chars().filter(char::is_ascii_digit).count() >= 2
        });
        if !filled {
            break;
        }
        end = index + 1;
        if is_sum(name) {
            has_column_sums = true;
            break;
        }
    }
    names.truncate(end);
    if names.len() <= usize::from(has_column_sums) {
        return None;
    }
    placed.resize(names.len(), Vec::new());

    // Spalte der Summen: unter der Überschrift „Summe“, sonst die Beträge ganz rechts
    let sum_column = base
        .iter()
        .filter(|c| {
            c.x > right + 0.5 * spacing && (level(c) - top).abs() < pitch && is_sum(&c.text)
        })
        .map(|c| c.x)
        .next_back()
        .or_else(|| {
            let far: Vec<f32> = numbers(base)
                .iter()
                .map(|i| &base[*i])
                .filter(|c| {
                    c.x > right + 0.5 * spacing
                        && nearest(level(c), &names).is_some()
                        && !amounts(&c.text).is_empty()
                })
                .map(|c| c.x)
                .collect();
            (far.len() * 2 >= names.len()).then(|| far.iter().copied().fold(0.0, f32::max))
        });
    columns.extend(sum_column);

    let mut tally = vec![vec![BTreeMap::<i64, u32>::new(); columns.len()]; names.len()];
    for pass in passes {
        // Bruchstücke derselben Zelle zusammensetzen: "11" und "89"
        let mut pieces: BTreeMap<(usize, usize), Vec<&Cell>> = BTreeMap::new();
        for index in numbers(pass) {
            let cell = &pass[index];
            let Some(row) = nearest(level(cell), &names) else {
                continue;
            };
            let column = columns
                .iter()
                .enumerate()
                .map(|(c, x)| ((x - cell.x).abs(), c))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .filter(|(distance, _)| *distance < 0.6 * spacing);
            if let Some((_, column)) = column {
                pieces.entry((row, column)).or_default().push(cell);
            }
        }
        for ((row, column), mut cells) in pieces {
            cells.sort_by(|a, b| a.x.total_cmp(&b.x));
            let text = cells
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            for (value, weight) in amounts(&text) {
                *tally[row][column].entry(value).or_default() += weight;
            }
        }
    }
    let votes = tally
        .iter()
        .map(|row| row.iter().map(ranked).collect())
        .collect();
    let dues = header.iter().map(|h| h.due).collect();
    let parts = names.len() - usize::from(has_column_sums);
    // Die beste Schreibweise jeder Bezeichnung aus allen Durchläufen
    let labels = names[..parts]
        .iter()
        .map(|(y, name)| {
            passes
                .iter()
                .flat_map(|pass| {
                    pass.iter()
                        .filter(|c| c.x < left && (level(c) - y).abs() < 0.5 * pitch)
                })
                .map(|c| label(&[c]))
                .chain([name.clone()])
                .filter_map(|text| bescheid::errors(&text).map(|errors| (errors, text)))
                .min_by_key(|(errors, _)| *errors)
                .map_or_else(|| name.clone(), |(_, text)| text)
        })
        .collect();
    build(dues, labels, votes, sum_column.is_some(), has_column_sums)
}

/// Tabelle aus dem Text einer PDF: die Termine hintereinander, dann je Zeile die Bezeichnung und
/// ihre Beträge, egal wo der Text umbricht
pub fn from_text(rows: &[String]) -> Option<Table> {
    enum Token<'a> {
        Date(Date),
        Amount(i64),
        Word(&'a str),
    }
    let tokens: Vec<Token> = rows
        .iter()
        .flat_map(|row| row.split_whitespace())
        .filter(|word| !matches!(*word, "€" | "EUR" | "|"))
        .map(|word| {
            let bare = word.trim_end_matches(['€', ':', ';']);
            let is_amount = bare
                .rsplit_once(',')
                .is_some_and(|(euros, cents)| !euros.is_empty() && cents.len() == 2)
                && bare
                    .chars()
                    .all(|c| c.is_ascii_digit() || ".,-".contains(c));
            match (date(bare), is_amount) {
                (Some(date), _) => Token::Date(date),
                (None, true) => amounts(bare)
                    .first()
                    .map_or(Token::Word(word), |(value, _)| Token::Amount(*value)),
                (None, false) => Token::Word(word),
            }
        })
        .collect();
    let mut start = 0;
    while start < tokens.len() {
        let dues: Vec<Option<Date>> = tokens[start..]
            .iter()
            .map_while(|token| match token {
                Token::Date(date) => Some(Some(*date)),
                _ => None,
            })
            .collect();
        if dues.len() < 2 {
            start += dues.len().max(1);
            continue;
        }
        let mut labels = Vec::new();
        let mut votes: Vec<Vec<Votes>> = Vec::new();
        let mut words: Vec<&str> = Vec::new();
        let mut has_row_sums = None;
        let mut has_column_sums = false;
        let mut at = start + dues.len();
        // Überschrift der Summenspalte
        if matches!(tokens.get(at), Some(Token::Word(word)) if is_sum(word)) {
            at += 1;
            has_row_sums = Some(true);
        }
        while at < tokens.len() {
            match &tokens[at] {
                Token::Word(word) => {
                    words.push(word);
                    at += 1;
                }
                Token::Date(_) => break,
                Token::Amount(_) => {
                    let values: Vec<i64> = tokens[at..]
                        .iter()
                        .map_while(|token| match token {
                            Token::Amount(value) => Some(*value),
                            _ => None,
                        })
                        .collect();
                    let expected = has_row_sums.map(|sums| dues.len() + usize::from(sums));
                    let fits = match expected {
                        Some(expected) => values.len() == expected,
                        None => values.len() == dues.len() || values.len() == dues.len() + 1,
                    };
                    if !fits || words.is_empty() || words.len() > 8 {
                        break;
                    }
                    has_row_sums = Some(values.len() > dues.len());
                    at += values.len();
                    votes.push(values.into_iter().map(|value| vec![value]).collect());
                    let label = std::mem::take(&mut words).join(" ");
                    if is_sum(&label) {
                        has_column_sums = true;
                        break;
                    }
                    labels.push(label);
                }
            }
        }
        if !labels.is_empty() {
            return build(
                dues,
                labels,
                votes,
                has_row_sums == Some(true),
                has_column_sums,
            );
        }
        start = at.max(start + 1);
    }
    None
}

/// Liste der Fälligkeiten ohne Aufteilung: je Zeile ein Termin und sein Betrag, zusammen der
/// Gesamtbetrag
pub fn from_list(rows: &[String], total: i64) -> Option<Table> {
    let mut columns: Vec<Column> = Vec::new();
    for row in rows {
        let mut dates = row.split_whitespace().filter_map(date);
        let (Some(due), None) = (dates.next(), dates.next()) else {
            continue;
        };
        let Some(amount) = last_amount(row).filter(|amount| *amount > 0) else {
            continue;
        };
        columns.push(Column {
            due: Some(due),
            total: amount,
        });
    }
    let sum: i64 = columns.iter().map(|c| c.total).sum();
    (columns.len() >= 2 && sum == total).then_some(Table {
        columns,
        rows: Vec::new(),
        consistent: true,
    })
}

/// Betrag je Rate für jede Komponente. Führt die Tabelle weniger Abgaben auf als der Bescheid
/// oder nur Summen, teilen sich die Jahresbeträge im Verhältnis der Raten.
pub fn installments(table: &Table, components: &[(String, i64)]) -> Vec<Row> {
    let sum: i64 = components.iter().map(|(_, amount)| amount).sum();
    let total: i64 = table.columns.iter().map(|c| c.total).sum();
    let topics = |labels: &mut dyn Iterator<Item = &str>| -> BTreeSet<&'static str> {
        labels
            .filter_map(bescheid::topic_of)
            .map(|t| t.name)
            .collect()
    };
    let known = topics(&mut table.rows.iter().map(|r| r.label.as_str()));
    let wanted = topics(&mut components.iter().map(|(label, _)| label.as_str()));
    if !table.rows.is_empty() && (sum != total || wanted.is_subset(&known)) {
        return table.rows.clone();
    }
    let weights: Vec<i128> = table.columns.iter().map(|c| i128::from(c.total)).collect();
    components
        .iter()
        .map(|(label, amount)| Row {
            label: label.clone(),
            amounts: split::distribute(i128::from(*amount), &weights)
                .into_iter()
                .map(|part| i64::try_from(part).unwrap_or(0))
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(rows: &[(f32, &[(f32, &str)])]) -> Vec<Cell> {
        rows.iter()
            .flat_map(|(y, row)| {
                row.iter().map(move |(x, text)| Cell {
                    text: (*text).to_owned(),
                    x: *x,
                    y: *y + 0.01 * x,
                    height: 0.01,
                })
            })
            .collect()
    }

    /// Liest eine Datei, etwa zum Prüfen von Änderungen an der Erkennung:
    /// `BILD=foto.jpg cargo test liest_datei -- --ignored --nocapture`
    #[test]
    #[ignore = "braucht eine Datei"]
    fn liest_datei() {
        let bytes = std::fs::read(std::env::var("BILD").unwrap()).unwrap();
        let start = std::time::Instant::now();
        let scan = common::scan::scan(&bytes, reader(), &|_, _| {}).unwrap();
        println!(
            "{}\n{:#?}\n{:?}",
            scan.rows.join("\n"),
            of_scan(&scan),
            start.elapsed()
        );
    }

    #[test]
    fn reads_amounts_of_a_cell() {
        let best = |text: &str| amounts(text).first().map(|(value, _)| *value);
        for (text, value) in [
            ("218.93", 21_893),
            ("229.396", 22_939),
            ("2.536.75 E", 253_675),
            ("11 89 5", 1_189),
            ("22939", 22_939),
            ("1.234.567,89 €", 123_456_789),
            ("634.24 6", 63_424),
        ] {
            assert_eq!(best(text), Some(value), "{text}");
        }
        assert!(amounts("47586").contains(&(4_758, 1)));
        for text in ["", "A", "1o", "218.9e", "02406/83-230"] {
            assert_eq!(best(text), None, "{text}");
        }
    }

    #[test]
    fn reads_dates_of_a_cell() {
        assert_eq!(date("15.02.25"), Date::new(2025, 2, 15));
        assert_eq!(date("15.11 .25"), Date::new(2025, 11, 15));
        assert_eq!(date("15.08.2025"), Date::new(2025, 8, 15));
        assert_eq!(date("15.71.25"), None);
        assert_eq!(date("115.386"), None);
        assert!(is_likely(&["F?lligkeit  15.02.2515.05.25 15.08.25".into()]));
        assert!(!is_likely(&["Datum: 31.07.2024".into()]));
    }

    /// Verlesene, zerrissene und fehlende Zellen: die Summen und der zweite Durchlauf
    /// entscheiden (Beträge ausgedacht)
    #[test]
    fn repairs_cells_by_the_sums() {
        let x = [0.10, 0.40, 0.52, 0.64, 0.95];
        let first = cells(&[
            (
                0.10,
                &[
                    (x[0], "F?lligkeit"),
                    (x[1], "15.02.25"),
                    (x[2], "15.05.25"),
                    (x[3], "15.08.25"),
                    (x[4], "Summe"),
                ],
            ),
            (
                0.13,
                &[
                    (x[0], "Grundsteuer B"),
                    (x[1], "100.10"),
                    (x[2], "700.70"),
                    (x[3], "100.12"),
                    (x[4], "300.32"),
                ],
            ),
            (
                0.16,
                &[
                    (x[0], "Abfallgeb?hren"),
                    (x[1], "50.00"),
                    (x[2], "50"),
                    (x[2] + 0.03, "00"),
                    (x[4], "150.02"),
                ],
            ),
            (
                0.19,
                &[
                    (x[0], "Summe"),
                    (x[1], "150.10"),
                    (x[2], "150.10"),
                    (x[3], "150.14"),
                    (x[4], "450.34"),
                ],
            ),
            (0.22, &[(x[0], "Hinweis: Rufen Sie an"), (x[2], "02406/83")]),
        ]);
        let table = from_cells(&[first]).unwrap();
        assert!(table.consistent, "{table:?}");
        assert_eq!(
            table.columns,
            [(2, 15_010), (5, 15_010), (8, 15_014)].map(|(month, total)| Column {
                due: Date::new(2025, month, 15),
                total
            })
        );
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].amounts, [10_010, 10_010, 10_012]);
        assert_eq!(table.rows[1].label, "Abfallgebühren");
        assert_eq!(table.rows[1].amounts, [5_000, 5_000, 5_002]);
    }

    /// Mehrere verlesene Raten in einer Zeile und ein unlesbarer Termin
    #[test]
    fn repairs_a_row_and_a_date() {
        let x = [0.10, 0.36, 0.48, 0.60, 0.72, 0.95];
        let table = from_cells(&[cells(&[
            (
                0.10,
                &[
                    (x[1], "15.02.25"),
                    (x[2], "15.05.25"),
                    (x[3], "15.08.25"),
                    (x[4], "15.71.25"),
                    (x[5], "Summe"),
                ],
            ),
            (
                0.13,
                &[
                    (x[0], "Grundsteuer"),
                    (x[1], "150.10"),
                    (x[2], "150.10"),
                    (x[3], "150.10"),
                    (x[4], "150.12"),
                    (x[5], "600.42"),
                ],
            ),
            (
                0.16,
                &[
                    (x[0], "Abfall"),
                    (x[1], "20.30"),
                    (x[2], "120.30"),
                    (x[3], "20.30"),
                    (x[4], "120.30"),
                    (x[5], "481.20"),
                ],
            ),
            (
                0.19,
                &[
                    (x[0], "Winterdienst"),
                    (x[2], "11.10"),
                    (x[3], "17.10"),
                    (x[4], "11.10"),
                    (x[5], "44.40"),
                ],
            ),
            (
                0.22,
                &[
                    (x[0], "Summe"),
                    (x[1], "281.50"),
                    (x[2], "281.50"),
                    (x[3], "281.50"),
                    (x[4], "281.52"),
                    (x[5], "1.126.02"),
                ],
            ),
        ])])
        .unwrap();
        assert!(table.consistent, "{table:?}");
        assert_eq!(table.columns[3].due, Date::new(2025, 11, 15));
        assert_eq!(table.rows[1].amounts, [12_030; 4]);
        assert_eq!(table.rows[2].amounts, [1_110; 4]);
    }

    #[test]
    fn does_not_invent_a_consistent_table() {
        let x = [0.10, 0.40, 0.52, 0.95];
        let table = from_cells(&[cells(&[
            (
                0.10,
                &[(x[1], "15.02.25"), (x[2], "15.05.25"), (x[3], "Summe")],
            ),
            (
                0.13,
                &[
                    (x[0], "Grundsteuer"),
                    (x[1], "10.00"),
                    (x[2], "20.00"),
                    (x[3], "50.00"),
                ],
            ),
            (
                0.16,
                &[
                    (x[0], "Abfall"),
                    (x[1], "11.00"),
                    (x[2], "21.00"),
                    (x[3], "70.00"),
                ],
            ),
        ])])
        .unwrap();
        assert!(!table.consistent);
        assert_eq!(table.rows[0].amounts, [1_000, 2_000]);
    }

    #[test]
    fn reads_the_text_of_a_pdf() {
        let rows: Vec<String> = [
            "Bescheid vom 10.01.2025",
            "Fälligkeit 15.02.2025 15.05.2025",
            "Summe",
            "Grundsteuer B 100,00 € 100,00 €",
            "200,00 €",
            "Müllabfuhr",
            "50,00 €",
            "50,02 €",
            "100,02 €",
            "Summe 150,00 € 150,02 € 300,02 €",
            "Zahlbar sofort 1,00 €",
        ]
        .map(str::to_owned)
        .to_vec();
        let table = from_text(&rows).unwrap();
        assert!(table.consistent);
        assert_eq!(table.columns[1].total, 15_002);
        assert_eq!(table.rows[1].label, "Müllabfuhr");
        assert_eq!(table.rows[1].amounts, [5_000, 5_002]);
        assert_eq!(
            from_text(&["Zeitraum 01.01.2025 31.12.2025 Betrag".into()]),
            None
        );
    }

    #[test]
    fn spreads_yearly_amounts_over_the_installments() {
        let rows: Vec<String> = [
            "Fällig am 15.02.2025 150,00 €",
            "Fällig am 15.08.2025 150,02 €",
            "Bescheid vom 10.01.2025",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(from_list(&rows, 30_000), None);
        let table = from_list(&rows, 30_002).unwrap();
        let components = [
            ("Grundsteuer B".to_owned(), 20_001),
            ("Müll".to_owned(), 10_001),
        ];
        let spread = installments(&table, &components);
        assert_eq!(spread[0].amounts.iter().sum::<i64>(), 20_001);
        assert_eq!(spread[1].amounts.iter().sum::<i64>(), 10_001);
        assert!((spread[0].amounts[0] - 10_000).abs() <= 1);

        // Die Tabelle nennt alle Abgaben: ihre Beträge gelten
        let full = Table {
            rows: vec![
                Row {
                    label: "Grundsteuer B".into(),
                    amounts: vec![9_999, 10_002],
                },
                Row {
                    label: "Abfallgebühren".into(),
                    amounts: vec![5_001, 5_000],
                },
            ],
            ..table
        };
        assert_eq!(installments(&full, &components), full.rows);
        // Fehlt ihr eine, gelten die Jahresbeträge
        let partial = Table {
            rows: full.rows[..1].to_vec(),
            ..full
        };
        assert_eq!(installments(&partial, &components).len(), 2);
    }
}
