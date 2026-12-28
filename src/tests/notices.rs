//! Bescheide der Sammelpositionen: lesen, zuordnen, prüfen und Belege danach aufteilen

use super::{Service, house, open, row};
use common::testing::{Page, TestDb, latex};
use std::time::Duration;

/// Bescheid mit vier Raten, wie ihn eine Stadt verschickt
const NOTICE: &str = r"\documentclass{article}
\usepackage[T1]{fontenc}\usepackage[utf8]{inputenc}\usepackage[a4paper,margin=2cm]{geometry}
\begin{document}
\section*{Grundbesitzabgabenbescheid 2025}
Stadt Musterstadt, Bescheid vom 10.01.2025

\bigskip
\begin{tabular}{lrrrrr}
Abgabe & 15.02.2025 & 15.05.2025 & 15.08.2025 & 15.11.2025 & Summe \\
Grundsteuer B & 150,00 & 150,00 & 150,00 & 150,00 & 600,00 \\
Straßenreinigung & 25,00 & 25,00 & 25,00 & 25,00 & 100,00 \\
Niederschlagswasser & 75,00 & 75,00 & 75,00 & 75,00 & 300,00 \\
Summe & 250,00 & 250,00 & 250,00 & 250,00 & 1.000,00 \\
\end{tabular}

\bigskip
Gesamtbetrag 1.000,00 EUR
\end{document}";

/// Sammelposition mit Belegen für vier Quartale 2025
async fn group(s: &Service) -> (i32, i32) {
    let property = house(&s.db).property;
    let group = s
        .position(property, "Grundbesitzabgaben", "area", &[])
        .await;
    for (from, to) in [
        ("01.01.2025", "31.03.2025"),
        ("01.04.2025", "30.06.2025"),
        ("01.07.2025", "30.09.2025"),
        ("01.10.2025", "31.12.2025"),
    ] {
        s.cost(property, group, "250", from, to).await;
    }
    (property, group)
}

/// Wartet, bis der Bescheid gelesen ist, und öffnet ihn
async fn read(s: &Service, page: &Page) -> Page {
    let path = page.redirect().to_owned();
    for _ in 0..300 {
        let state = s.browser.part(&format!("{path}/stand")).await;
        if state.html().is_empty() {
            assert_eq!(state.header("hx-refresh"), "true");
            return s.browser.get(&path).await.ok();
        }
        state.shows("Der Bescheid wird gelesen");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{path} wird nicht fertig");
}

/// Aufteilung der Belege: „2025-01-01 Grundsteuer 150.00“
fn parts(s: &Service) -> Vec<String> {
    s.db.list(
        "SELECT c.service_from || ' ' || coalesce(p.name, 'nicht umgelegt') || ' '
                || round(t.amount, 2)
         FROM operating_costs.cost_parts t JOIN operating_costs.costs c ON c.id = t.cost_id
         LEFT JOIN operating_costs.positions p ON p.id = t.position_id
         ORDER BY c.service_from, p.name NULLS LAST",
    )
}

#[tokio::test]
async fn reads_a_notice_and_splits_the_costs() {
    let s = open(TestDb::new()).await;
    let (property, group) = group(&s).await;
    let tax = s.position(property, "Grundsteuer", "area", &[]).await;
    let upload = format!("/nebenkosten/positionen/{group}/bescheide");
    let pdf = latex::compile(NOTICE).unwrap();
    let answer = s.browser.upload(&upload, "Bescheid 2025.pdf", &pdf).await;
    let page = read(&s, &answer).await;
    page.shows("Aus dem Text der PDF: 4 Raten mit 3 Komponenten, zusammen 1.000,00 €.")
        .shows("Alle Summen gehen auf. Bitte prüfen und speichern.")
        .shows("Einige Komponenten haben noch keine Unterposition.");
    let path = answer.redirect().to_owned();
    assert_eq!(s.files("bescheide"), ["00001.pdf"]);
    let file = s.browser.get(&format!("{path}/datei")).await;
    assert_eq!(file.header("content-type"), "application/pdf");
    // Ein Vorschaubild gibt es nur, wenn die Texterkennung eines braucht
    let preview = s.browser.get(&format!("{path}/vorschau")).await;
    assert_eq!(preview.status, 404);

    // Die vorhandene Position wird Unterposition, die anderen beiden entstehen neu
    let map = format!("{path}/zuordnung");
    let form = page.form(&map);
    assert_eq!(
        ["ziel_0", "ziel_1", "ziel_2"].map(|field| form.get(field).to_owned()),
        [
            format!("p{tax}"),
            "neu:Straßenreinigung".into(),
            "neu:Niederschlagswasser".into()
        ]
    );
    let page = s.submit(&form).await;
    page.shows("Neue Unterpositionen: Straßenreinigung, Niederschlagswasser.")
        .shows("Vorschlag, noch nicht gespeichert")
        .shows("Summe gleich Gesamtbetrag");
    let save = page.form(&path);
    assert_eq!(save.get("faellig_3"), "15.11.2025");
    assert_eq!(save.get("summe_0"), "250,00");
    assert_eq!(save.get(&format!("betrag_{tax}_0")), "150,00");
    assert_eq!(
        [save.get("von"), save.get("bis")],
        ["01.01.2025", "31.12.2025"]
    );

    let page = s.submit(&save).await;
    page.shows("Bescheid gespeichert. Belege über die Summe einer Rate: 4.")
        .hides("noch nicht gespeichert:")
        .shows("Belege nach diesem Bescheid");
    let quarter = ["2025-01-01", "2025-04-01", "2025-07-01", "2025-10-01"];
    let expected: Vec<String> = quarter
        .iter()
        .flat_map(|day| {
            [
                "Grundsteuer 150.00",
                "Niederschlagswasser 75.00",
                "Straßenreinigung 25.00",
            ]
            .map(|part| format!("{day} {part}"))
        })
        .collect();
    assert_eq!(parts(&s), expected);
    let year = format!("/objekte/{property}/kosten?von=2025-01-01&bis=2025-12-31");
    let page = s.get(&year).await;
    assert!(row(&page, "Straßenreinigung").ends_with("100,00 €"));

    // Unterpositionen haben keinen eigenen Bescheid
    let wrong = format!("/nebenkosten/positionen/{tax}/bescheide/neu");
    let answer = s.browser.post(&wrong, &[]).await;
    s.browser.follow(&answer).await.ok().shows(
        "Grundsteuer ist Unterposition von Grundbesitzabgaben. Den Bescheid bitte bei \
         Grundbesitzabgaben hochladen.",
    );

    // Noch einmal lesen: Die Zuordnung ist bekannt, es fehlt nur das Speichern
    let answer = s.browser.post(&format!("{path}/erkennen"), &[]).await;
    let page = read(&s, &answer).await;
    page.shows("Vorschlag, noch nicht gespeichert")
        .hides("Einige Komponenten haben noch keine Unterposition.");
    s.submit(&page.form(&path)).await;

    // Löschen: Die Belege sind wieder offen, die Dateien weg
    let delete = format!("{path}/loeschen");
    let mut form = s.browser.get(&path).await.ok().form(&delete);
    s.submit(&form)
        .await
        .shows("Zum Löschen bitte „Bescheid löschen“ ankreuzen.");
    form.check("bestaetigt", "ja");
    s.submit(&form).await.shows("gelöscht.");
    assert_eq!(s.files("bescheide"), [""; 0]);
    s.get(&year).await.shows("4 von 4 nicht aufgeteilt");
}

#[tokio::test]
async fn takes_a_notice_by_hand() {
    let s = open(TestDb::new()).await;
    let (property, group) = group(&s).await;
    let parent = group.to_string();
    let part = [("teil_von", parent.as_str())];
    let tax = s.position(property, "Grundsteuer", "area", &part).await;
    let street = s
        .position(property, "Straßenreinigung", "area", &part)
        .await;
    let page = s.get(&format!("/positionen/{group}")).await;
    let page = s
        .submit(&page.form(&format!("/nebenkosten/positionen/{group}/bescheide/neu")))
        .await;
    page.shows("Bitte die Beträge laut Bescheid eintragen.")
        .shows("Ohne Datei eingetragen.");
    let path = page.path.split('?').next().unwrap().to_owned();
    let form = page.form(&path);
    let (tax, street) = (format!("betrag_{tax}_0"), format!("betrag_{street}_0"));

    for (fields, message) in [
        (vec![("von", "")], "Gilt ab fehlt."),
        (
            vec![("von", "01.01.2025"), ("bis", "31.12.2024")],
            "„Bis“ liegt vor „Gilt ab“.",
        ),
        (vec![], "Bitte mindestens einen Betrag eintragen."),
        (
            vec![(tax.as_str(), "-5")],
            "Grundsteuer: Der Betrag darf nicht negativ sein.",
        ),
        (vec![("gesamt", "viel")], "Gesamtbetrag: "),
        (vec![("faellig_0", "bald"), (tax.as_str(), "5")], "fällig"),
        (
            vec![
                (tax.as_str(), "200"),
                (street.as_str(), "60"),
                ("summe_0", "250"),
            ],
            "Unterpositionen: Zusammen 260,00 €, das ist mehr als die Summe 250,00 €.",
        ),
    ] {
        let mut wrong = form.clone();
        for (field, value) in &fields {
            wrong.set(field, value);
        }
        let page = s.submit(&wrong).await;
        assert!(page.errors().contains(message), "{}", page.errors());
    }

    // Prüfen rechnet nur, eine Rate mehr bekommt eine Spalte
    let mut form = form;
    form.set("titel", "Bescheid der Stadt")
        .set("von", "01.01.2025")
        .set("bis", "31.12.2025")
        .set("gesamt", "1.000")
        .set(&tax, "700")
        .set(&street, "200")
        .press("Prüfen");
    let page = s.submit(&form).await;
    page.shows("Neu gerechnet, noch nicht gespeichert.")
        .shows("Summe weicht um -100,00 € vom Gesamtbetrag ab");
    let mut form = page.form(&path);
    form.press("Rate hinzufügen");
    let page = s.submit(&form).await;
    page.shows("Rate hinzugefügt, noch nicht gespeichert.");
    let form = page.form(&path);
    assert_eq!(form.get("raten"), "2");
    assert_eq!(form.get(&tax), "700");
    assert!(
        !s.db
            .get::<bool>("SELECT confirmed FROM operating_costs.splits")
    );

    // Jahresbeträge passen zu keiner Rate: Die Belege teilen sich im Verhältnis 7 : 2
    let mut form = form;
    form.set("summe_0", "1000");
    let page = s.submit(&form).await;
    page.shows("Im Verhältnis der Beträge aufgeteilt: 4.")
        .shows("nicht umgelegt");
    assert_eq!(
        parts(&s)[..3],
        [
            "2025-01-01 Grundsteuer 175.00",
            "2025-01-01 Straßenreinigung 50.00",
            "2025-01-01 nicht umgelegt 25.00",
        ]
    );
    // Ein späterer Beleg über dieselbe Summe folgt der bekannten Aufteilung
    s.cost(property, group, "250", "01.01.2026", "31.03.2026")
        .await;
    assert_eq!(parts(&s).len(), 15);
}

#[tokio::test]
async fn survives_unreadable_files() {
    let s = open(TestDb::new()).await;
    // Laufende Erkennungen merkt sich der Prozess nach Nummer, hier teilen ihn sich die Tests
    s.db.run("ALTER TABLE operating_costs.splits ALTER COLUMN id RESTART WITH 500");
    let (_, group) = group(&s).await;
    let upload = format!("/nebenkosten/positionen/{group}/bescheide");
    let answer = s.browser.upload(&upload, "brief.txt", b"kein Bild").await;
    let page = s.browser.follow(&answer).await.ok();
    assert!(!page.notices().is_empty());
    let count = "SELECT count(*) FROM operating_costs.splits";
    assert_eq!(s.db.get::<i64>(count), 0);

    let answer = s
        .browser
        .upload(&upload, "kaputt.pdf", b"%PDF-1.7 kaputt")
        .await;
    let page = read(&s, &answer).await;
    page.shows("Bitte die Beträge eintragen.");
    let file = s.dir.path().join("bescheide/00500.pdf");
    std::fs::remove_file(file).unwrap();
    let path = answer.redirect().to_owned();
    let answer = s.browser.post(&format!("{path}/erkennen"), &[]).await;
    read(&s, &answer)
        .await
        .shows("Die Datei des Bescheids fehlt.");
    assert_eq!(s.browser.get(&format!("{path}/datei")).await.status, 404);

    // Nach einem Neustart geht eine unterbrochene Erkennung weiter
    let interrupted = "UPDATE operating_costs.splits SET scanning = true, scan_note = ''";
    s.db.run(interrupted);
    crate::pages::resume_scans(s.state.clone());
    read(&s, &answer)
        .await
        .shows("Die Datei des Bescheids fehlt.");

    // Hat eine Datei den Service zweimal beendet, bleibt sie liegen. Die danach geht weiter.
    let next = s
        .browser
        .upload(&upload, "kaputt.pdf", b"%PDF-1.7 kaputt")
        .await;
    read(&s, &next).await;
    s.db.run(interrupted);
    s.db.run("UPDATE operating_costs.splits SET scan_attempts = 2 WHERE id = 500");
    crate::pages::resume_scans(s.state.clone());
    read(&s, &next).await.shows("Kein Text erkannt");
    let page = read(&s, &answer).await;
    page.shows("Der Bescheid ließ sich nicht lesen. Bitte die Beträge eintragen.");
    // Auf Wunsch wieder von vorn
    let again = s.browser.post(&format!("{path}/erkennen"), &[]).await;
    read(&s, &again)
        .await
        .shows("Die Datei des Bescheids fehlt.");
}
