//! Eine ganze Abrechnung als Datei, eigene Vorlagen und Betrieb ohne einzelne Leserollen

use super::{START, Service, house, open, open_with, row};
use common::testing::{Page, TestDb, latex};
use serde_json::{Value, json};

/// Abrechnung 2024 wie in `statements::year`, hier aus einer Datei
fn file() -> Value {
    json!({
        "art": "nebenkostenabrechnung", "version": 1, "objekt": "Musterhaus",
        "von": "2024-01-01", "bis": "2024-12-31", "datum": "2025-03-01",
        "einheiten": ["EG", "og"],
        "einstellungen": { "gruss": "Freundliche Grüße", "schwelle": 100 },
        "co2": { "stand": "messdienst", "kosten": "12*3" },
        "positionen": [
            { "name": "Grundsteuer", "schluessel": "area", "kostenart": 1, "reihenfolge": 10 },
            { "name": "Müllabfuhr", "schluessel": "Wohneinheiten", "reihenfolge": 20,
              "abrechnung": "half_yearly", "leistung": "craft", "arbeitsanteil": "35,5" },
            { "name": "Wasser", "schluessel": "consumption", "zaehlerart": "Wasser",
              "reihenfolge": 30 },
            { "name": "Heizkosten", "schluessel": "direct", "reihenfolge": 40 }
        ],
        "belege": [
            { "position": "Grundsteuer", "von": "2024-01-01", "bis": "2024-12-31",
              "betrag": 1000 },
            { "position": "Müllabfuhr", "von": "2024-01-01", "bis": "2024-12-31",
              "betrag": "366,00", "rechnung": "183*2", "notiz": "zwei Raten",
              "arbeitskosten": 120.5 },
            { "position": "Wasser", "von": "2024-01-01", "bis": "2024-12-31", "betrag": "500" }
        ],
        "zaehler": [
            { "einheit": "EG", "zaehlerart": "Wasser", "zaehler": "Küche", "staende": [
                { "datum": "2023-12-31", "stand": "100" }, { "datum": "2024-12-31", "stand": 180 }
            ] },
            { "einheit": "OG", "zaehlerart": "Wasser", "zaehler": "Bad", "staende": [
                { "datum": "2023-12-31", "stand": "50" }, { "datum": "2024-06-30", "stand": "70" },
                { "datum": "2024-07-31", "stand": "70" }, { "datum": "2024-12-31", "stand": "95" }
            ] }
        ],
        "mietverhaeltnisse": [
            { "einheit": "EG", "mieter": "E. Muster", "von": "2024-01-01", "bis": "2024-12-31",
              "einzelbetraege": { "Heizkosten": "700" }, "vorauszahlungen": "1.200" },
            { "einheit": "OG", "mieter": "Beispiel", "von": "2024-01-01", "bis": "2024-06-30",
              "einzelbetraege": { "Heizkosten": 300 }, "vorauszahlungen": "6*120" },
            { "einheit": "OG", "mieter": "Leerstand", "von": "2024-07-01", "bis": "2024-07-31",
              "leerstand": true, "einzelbetraege": { "Heizkosten": "20" } },
            { "einheit": "OG", "mieter": "Emily Carter", "von": "2024-08-01", "bis": "2024-12-31",
              "einzelbetraege": { "Heizkosten": "250" }, "vorauszahlungen": "450",
              "anpassung": "auto" }
        ]
    })
}

async fn import(s: &Service, property: i32, file: &Value) -> Page {
    let path = format!("/nebenkosten/objekte/{property}/abrechnung-import");
    let bytes = serde_json::to_vec(file).unwrap();
    s.browser
        .upload(&path, "abrechnung.json", &bytes)
        .await
        .ok()
}

/// Summen der einzigen Abrechnung: Kosten, Mieter, Leerstand, Nachzahlungen, Guthaben
async fn sums(s: &Service) -> [String; 5] {
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.statements");
    let page = s.get(&format!("/abrechnungen/{id}")).await;
    assert_eq!(page.errors(), "");
    [
        "Kosten im Zeitraum",
        "Auf Mieter verteilt",
        "Leerstand (Vermieter)",
        "Nachzahlungen",
        "Guthaben",
    ]
    .map(|label| page.stat(label))
}

const SUMS: [&str; 5] = ["3.136,00 €", "3.066,62 €", "69,38 €", "746,71 €", "50,09 €"];

#[tokio::test]
async fn imports_a_whole_statement() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let page = import(&s, h.property, &file()).await;
    assert_eq!(page.errors(), "");
    page.shows("Kostenpositionen: 4 neu.")
        .shows("Belege: 3 neu.")
        .shows("Zähler in der Zählerverwaltung: 2 neu; Stände: 6 neu oder geändert.")
        .shows("Mietverhältnisse: 3 aus der Eingangskontrolle.")
        .shows("Einzelbeträge für 1 Leerstand-Abschnitt(e).")
        .hides("Achtung")
        .hides("Hinweis der Abrechnung");
    // Dieselben Beträge wie von Hand eingegeben
    assert_eq!(sums(&s).await, SUMS);

    // Export, löschen, wieder einlesen: nichts geht verloren, nichts kommt doppelt
    let export = "/nebenkosten/abrechnungen/1/datei";
    let first = s.browser.get(export).await.json();
    assert_eq!(first["co2"]["kosten"], "12*3");
    assert_eq!(first["positionen"][1]["arbeitsanteil"], "35,50");
    assert_eq!(first["belege"][1]["arbeitskosten"], "120,50");
    s.db.run("DELETE FROM operating_costs.statements");
    let page = import(&s, h.property, &first).await;
    page.shows("Kostenpositionen: 4 schon vorhanden.")
        .shows("Belege: 3 schon vorhanden.")
        .shows("2 vorhanden; Stände: 6 unverändert.");
    assert_eq!(sums(&s).await, SUMS);
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.statements");
    let path = format!("/nebenkosten/abrechnungen/{id}/datei");
    assert_eq!(s.browser.get(&path).await.json(), first);

    // In eine andere Installation ohne Mietverhältnisse und ohne Zählerverwaltung
    let other = open(TestDb::new()).await;
    let property = other.db.property("Musterhaus");
    other.db.unit(property, "EG", "apartment", 60.0);
    other.db.unit(property, "OG", "apartment", 40.0);
    other
        .db
        .run("REVOKE ALL ON ALL TABLES IN SCHEMA meters FROM meters_writer");
    let page = import(&other, property, &first).await;
    page.shows("Zähler in den Nebenkosten: 2 neu;")
        .shows("3 nur in dieser Abrechnung");
    assert_eq!(sums(&other).await, SUMS);
    let exported = other.browser.get(export).await.json();
    for field in ["co2", "positionen", "belege"] {
        assert_eq!(exported[field], first[field], "{field}");
    }
}

#[tokio::test]
async fn maps_the_tenants_of_the_file() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let mut file = file();
    // Emily fehlt in der Datei, Paul zieht früher aus, Erika hat anders gezahlt
    let tenants = file["mietverhaeltnisse"].as_array_mut().unwrap();
    tenants.pop();
    tenants[1]["bis"] = "2024-06-15".into();
    tenants[2]["von"] = "2024-06-16".into();
    tenants[0]["vorauszahlungen"] = "10*100+150".into();
    tenants[0]["empfaenger"] = "Erika Muster\nPostfach 1".into();
    file["zaehler"] = json!([]);
    let page = import(&s, h.property, &file).await;
    page.shows("davon mit abweichender Mietzeit")
        .shows("1 mit abweichender Summe der Vorauszahlungen")
        .shows("Achtung: Emily Carter (OG) steht in der Eingangskontrolle, aber nicht in der Datei")
        .shows("Hinweis der Abrechnung: ");
    let page = s.get("/abrechnungen/1").await;
    assert!(row(&page, "Paul").contains("(167 Tage) anteilig angepasst"));
    assert!(row(&page, "Erika").contains("| 1.150,00 € |"));
    let inputs: Value = serde_json::from_str(&s.db.get::<String>(&format!(
        "SELECT inputs::text FROM operating_costs.letters WHERE contract_id = {}",
        h.erika
    )))
    .unwrap();
    assert_eq!(inputs["empfaenger"], "Erika Muster\nPostfach 1");
    assert_eq!(inputs["vorauszahlungen_text"], "10 × 100,00 € + 150,00 €");
    assert_eq!(
        inputs["anpassung"], "nein",
        "ohne Angabe keine neue Vorauszahlung"
    );
}

#[tokio::test]
async fn a_wrong_file_changes_nothing() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let empty = [
        "positions",
        "costs",
        "statements",
        "letters",
        "tenancies",
        "meters",
        "splits",
    ];
    // (Stelle in der Datei, falscher Wert, Meldung)
    for (place, value, message) in [
        ("/art", json!("rechnung"), "Die Datei ist keine Abrechnung"),
        ("/version", json!(2), "verstanden wird bis Version 1"),
        (
            "/objekt",
            json!("Anderswo"),
            "Die Datei gehört zu „Anderswo“, importiert wird in „Musterhaus“.",
        ),
        ("/von", json!(""), "Zeitraum: von fehlt."),
        (
            "/von",
            json!("2024-01-15"),
            "Die Abrechnung beginnt an einem Monatsersten.",
        ),
        ("/bis", json!("2025-01-31"), "länger als zwölf Monate"),
        (
            "/datum",
            json!("2024-12-31"),
            "Die Schreiben können erst nach dem Ende",
        ),
        (
            "/einheiten",
            json!([]),
            "Bitte die Einheiten der Abrechnung angeben.",
        ),
        (
            "/einheiten/0",
            json!("Dach"),
            "Einheit „Dach“ gibt es im Objekt nicht.",
        ),
        ("/einstellungen/gruss", json!([1]), "ist kein Text"),
        (
            "/einstellungen",
            json!({ "farbe": "rot" }),
            "einstellungen.farbe gibt es nicht",
        ),
        ("/positionen/0/name", json!(" "), "Der Name fehlt."),
        (
            "/positionen/0/schluessel",
            json!("Kopfzahl"),
            "Umlageschlüssel „Kopfzahl“",
        ),
        (
            "/positionen/2/zaehlerart",
            json!(""),
            "Bei Verbrauch fehlt die Zählerart",
        ),
        (
            "/positionen/0/teil_von",
            json!("Abgaben"),
            "Die Sammelposition „Abgaben“ fehlt in der Datei.",
        ),
        (
            "/belege/0/position",
            json!("Aufzug"),
            "Kostenposition „Aufzug“ gibt es nicht.",
        ),
        (
            "/belege/0/bis",
            json!("2023-12-31"),
            "Das Ende der Leistung liegt vor ihrem Anfang.",
        ),
        ("/belege/0/betrag", json!(null), "Der Betrag fehlt."),
        ("/belege/0/arbeitskosten", json!("viel"), "arbeitskosten:"),
        (
            "/positionen/0/arbeitsanteil",
            json!(120),
            "bitte Prozent zwischen 0 und 100.",
        ),
        ("/belege/0/betrag", json!("1.2.3"), "Beleg 1 (Grundsteuer)"),
        (
            "/belege/0/aufteilung",
            json!([{ "position": "Wasser", "betrag": "1" }]),
            "Wasser ist keine Unterposition von Grundsteuer.",
        ),
        (
            "/zaehler/0/einheit",
            json!("Dach"),
            "Einheit „Dach“ gibt es im Objekt nicht.",
        ),
        ("/zaehler/0/zaehlerart", json!(""), "Die Zählerart fehlt."),
        (
            "/zaehler/0/staende/1/stand",
            json!(90),
            "Stand am 31.12.2024 ist kleiner als am 31.12.2023.",
        ),
        (
            "/zaehler/0/staende/1/stand",
            json!(""),
            "Stand am 31.12.2024 fehlt.",
        ),
        (
            "/zaehler/0/ausgebaut",
            json!("2024-06-30"),
            "liegt außerhalb der Einbauzeit.",
        ),
        (
            "/mietverhaeltnisse/0/einheit",
            json!("Garage"),
            "Garage gehört nicht zu den Einheiten der Abrechnung.",
        ),
        (
            "/mietverhaeltnisse/0/von",
            json!("2025-01-01"),
            "Die Mietzeit liegt nicht im Abrechnungszeitraum.",
        ),
        (
            "/mietverhaeltnisse/0/sprache",
            json!("fr"),
            "Sprache „fr“: bitte de oder en.",
        ),
        (
            "/mietverhaeltnisse/0/anpassung",
            json!("ja"),
            "anpassung „ja“: bitte nein, auto oder betrag.",
        ),
        (
            "/mietverhaeltnisse/0/einzelbetraege",
            json!({ "Strom": 1 }),
            "Kostenposition „Strom“ gibt es nicht.",
        ),
        (
            "/mietverhaeltnisse/0/einzelbetraege",
            json!({ "Wasser": 1 }),
            "„Wasser“ wird nicht als Einzelbetrag verteilt.",
        ),
        (
            "/mietverhaeltnisse/0/vorauszahlungen",
            json!("viel"),
            "Mietverhältnis 1",
        ),
    ] {
        let mut wrong = file();
        match wrong.pointer_mut(place) {
            Some(target) => *target = value,
            None => {
                let (parent, key) = place.rsplit_once('/').unwrap();
                wrong.pointer_mut(parent).unwrap()[key] = value;
            }
        }
        let page = import(&s, h.property, &wrong).await;
        assert!(
            page.errors().contains(message),
            "{place}: {}",
            page.errors()
        );
        for table in empty {
            let count: i64 =
                s.db.get(&format!("SELECT count(*) FROM operating_costs.{table}"));
            assert_eq!(count, 0, "{place}: {table}");
        }
    }
    assert_eq!(s.db.get::<i64>("SELECT count(*) FROM meters.meters"), 0);
    let path = format!("/nebenkosten/objekte/{}/abrechnung-import", h.property);
    for (bytes, message) in [
        (&b"position;von"[..], "keine Abrechnung im JSON-Format"),
        (b"{\"art\": ", "kein gültiges JSON"),
        (b"\xff\xfe", "kein UTF-8-Text"),
    ] {
        let page = s.browser.upload(&path, "x.json", bytes).await.ok();
        assert!(page.errors().contains(message), "{}", page.errors());
    }
    // Zweimal dieselbe Abrechnung geht erst nach dem Löschen
    import(&s, h.property, &file()).await;
    let page = import(&s, h.property, &file()).await;
    assert!(
        page.errors()
            .contains("gibt es schon eine Abrechnung ab 01.01.2024.")
    );
    // Vorhandene Positionen müssen passen
    s.db.run("DELETE FROM operating_costs.statements");
    let mut other = file();
    other["positionen"][0]["schluessel"] = "units".into();
    let page = import(&s, h.property, &other).await;
    assert!(
        page.errors()
            .contains("Die Kostenposition gibt es schon mit")
    );
}

/// Dateien vor 0.16.0 enthalten Bescheide statt der Aufteilung je Beleg
#[tokio::test]
async fn reads_old_files_with_notices() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let mut file = file();
    let positions = file["positionen"].as_array_mut().unwrap();
    positions.push(json!({ "name": "Abgaben", "schluessel": "area" }));
    positions[0]["teil_von"] = "Abgaben".into();
    positions.push(json!({ "name": "Kehren", "schluessel": "area", "teil_von": "Abgaben" }));
    file["belege"][0] = json!({ "position": "Abgaben", "von": "2024-01-01", "bis": "2024-12-31",
                                "betrag": "900" });
    file["bescheide"] = json!([{ "position": "Abgaben", "titel": "Bescheid", "von": "2024-01-01",
        "gesamt": "1.000", "anteile": [
            { "bezeichnung": "Grundsteuer B", "betrag": "600", "position": "Grundsteuer" },
            { "bezeichnung": "Reinigung", "betrag": "300", "position": "Kehren" },
            { "bezeichnung": "Mahnung", "betrag": "100", "position": "" }
        ] }]);
    let page = import(&s, h.property, &file).await;
    assert_eq!(page.errors(), "");
    page.shows("Bescheide: 1 neu.");
    let page = s.get("/abrechnungen/1").await;
    assert_eq!(
        page.row("Abgaben")[..3],
        [
            "Abgaben",
            "je Beleg aufgeteilt, 90,00 € nicht umgelegt",
            "810,00 €"
        ]
    );
    assert_eq!(page.row("Kehren")[2], "270,00 €");

    for (place, value, message) in [
        (
            "/bescheide/0/position",
            json!("Fehlt"),
            "Die Kostenposition „Fehlt“ fehlt.",
        ),
        (
            "/bescheide/0/anteile/0/betrag",
            json!(""),
            "Grundsteuer B: Der Betrag fehlt.",
        ),
        (
            "/bescheide/0/anteile/0/position",
            json!("Wasser"),
            "Wasser ist keine Unterposition von Abgaben.",
        ),
        ("/bescheide/0/gesamt", json!("viel"), "gesamt: "),
    ] {
        s.db.run("DELETE FROM operating_costs.statements");
        let mut wrong = file.clone();
        *wrong.pointer_mut(place).unwrap() = value;
        let page = import(&s, h.property, &wrong).await;
        assert!(
            page.errors().contains(message),
            "{place}: {}",
            page.errors()
        );
    }
}

#[tokio::test]
async fn takes_own_templates_only_if_they_compile() {
    let s = open_with(TestDb::with_sample_data(), latex::real_builder().await).await;
    let path = "/nebenkosten/vorlagen/abrechnung.tex";
    let source = s.browser.get(path).await;
    assert_eq!(
        source.header("content-type"),
        "application/x-tex; charset=utf-8"
    );
    let source = source.html();
    let send = |text: String| {
        let browser = &s.browser;
        async move {
            browser
                .upload(path, "abrechnung.tex", text.as_bytes())
                .await
        }
    };
    for (text, message) in [
        (String::new(), "Bitte eine Datei auswählen."),
        ("x".repeat(257 * 1024), "Die Datei ist größer als 256 KB."),
        (format!("{source}<% if %>"), "abrechnung.tex: "),
        (
            format!("{source}\n\\gibtesnicht"),
            "ergibt mit den Beispielabrechnungen kein PDF:",
        ),
    ] {
        let page = send(text).await.ok();
        assert!(page.errors().contains(message), "{}", page.errors());
    }
    let huge = send("x".repeat(300 * 1024)).await;
    assert_eq!(huge.status, 413);
    huge.shows("Die Datei ist zu groß.");
    let latin = s.browser.upload(path, "abrechnung.tex", b"\xe4").await.ok();
    assert!(latin.errors().contains("nicht in UTF-8 gespeichert"));
    assert_eq!(s.browser.get(path).await.html(), source);

    let own = format!("{source}\n% eigene Fassung");
    let answer = send(own.clone()).await;
    let page = s.browser.follow(&answer).await.ok();
    page.shows("abrechnung.tex gespeichert.");
    assert_eq!(s.browser.get(path).await.html(), own);
    let reset = page.form(&format!("{path}/zuruecksetzen"));
    s.submit(&reset)
        .await
        .shows("abrechnung.tex: wieder die mitgelieferte Vorlage.");
    assert_eq!(s.browser.get(path).await.html(), source);
    let unknown = s.browser.get("/nebenkosten/vorlagen/passwd").await;
    assert_eq!(unknown.status, 404);
}

/// Watchtower startet neue Versionen, bevor db-init ihre Rechte vergibt
#[tokio::test]
async fn tolerates_missing_roles() {
    let s = open(TestDb::with_sample_data()).await;
    s.db.lock("bank");
    s.get("/objekte/1/kosten")
        .await
        .shows("Die Umsätze sind nicht lesbar.");
    s.db.lock("rules");
    s.get("/objekte/1")
        .await
        .shows("Die Kategorien aus den Regeln sind nicht lesbar.");
    s.get("/objekte/1/kategorien")
        .await
        .shows("(Rolle rules_reader fehlt)");
    s.get("/objekte/1/kosten")
        .await
        .shows("Die Kategorien und Umsätze sind nicht lesbar.");
    for schema in ["lease_contracts", "mail", "categorization", "rent_letters"] {
        s.db.lock(schema);
    }
    s.get("/abrechnungen/1").await;
    s.get("/schreiben/1").await;
    s.db.lock("rent_check");
    s.db.lock("properties");
    for path in ["/", "/objekte/1", "/abrechnungen/1"] {
        let page = s.browser.get(&format!("/nebenkosten{path}")).await;
        assert_eq!(page.status, 503, "{path}");
        page.shows("Der Stack richtet die Leserechte ein (db-init)");
    }
}

#[tokio::test]
async fn unknown_addresses_are_not_found() {
    let s = open(TestDb::with_sample_data()).await;
    for path in [
        "objekte/99",
        "objekte/99/kategorien",
        "objekte/99/kosten",
        "objekte/99/ablesungen",
        "objekte/99/kosten/neu",
        "objekte/99/kosten/export",
        "objekte/99/ablesungen/export",
        "positionen/99",
        "bescheide/99",
        "bescheide/99/datei",
        "bescheide/99/stand",
        "zaehler/99",
        "kosten/9999",
        "abrechnungen/99",
        "abrechnungen/99/pdf",
        "abrechnungen/99/export",
        "abrechnungen/99/datei",
        "abrechnungen/99/einstellungen",
        "schreiben/99",
        "schreiben/99/pdf",
        "schreiben/99/tex",
        "schreiben/1/pdf",
    ] {
        let page = s.browser.get(&format!("{START}{path}")).await;
        assert_eq!(page.status, 404, "{path}");
    }
    for path in [
        "objekte/99/positionen/vorschlag",
        "positionen/99/loeschen",
        "positionen/99/bescheide/neu",
        "bescheide/99/loeschen",
        "bescheide/99/zuordnung",
        "zaehler/99/loeschen",
        "kosten/9999/loeschen",
        "abrechnungen/99/erzeugen",
        "abrechnungen/99/hinterlegen",
        "abrechnungen/99/loeschen",
        "mietzeiten/99/loeschen",
        "schreiben/99/hinterlegen",
        "vorlagen/passwd/zuruecksetzen",
    ] {
        let page = s.browser.post(&format!("{START}{path}"), &[]).await;
        assert_eq!(page.status, 404, "{path}");
    }
}
