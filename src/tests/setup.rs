//! Kostenpositionen, Kategorien, Zähler und Ablesungen

use super::{START, house, open, row, values};
use common::testing::{Page, TestDb};

#[tokio::test]
async fn maintains_cost_positions() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let page = format!("/objekte/{}", h.property);
    let create = format!("{page}/positionen");
    s.get("/")
        .await
        .shows("Noch keine Kostenpositionen. Jetzt einrichten.");

    // Jede falsche Eingabe hat ihre Meldung, die übrigen Felder bleiben stehen
    for (field, value, message) in [
        (
            "name",
            " ",
            "Bitte einen Namen eintragen, z. B. Grundsteuer.",
        ),
        ("schluessel", "", "Bitte einen Umlageschlüssel wählen."),
        ("kostenart", "18", "Die Kostenart ist ungültig."),
        (
            "reihenfolge",
            "erste",
            "Die Reihenfolge ist keine ganze Zahl.",
        ),
        ("abrechnung", "", "Bitte die Abrechnungsart wählen."),
        ("teil_von", "99", "Die Sammelposition gibt es nicht."),
        (
            "zaehlerart",
            " ",
            "Bei Verbrauch bitte die Zählerart eintragen, z. B. Wasser.",
        ),
    ] {
        let mut fields = vec![
            ("name", "Wasser"),
            ("schluessel", "consumption"),
            ("zaehlerart", "Wasser"),
            ("mengeneinheit", ""),
            ("kostenart", "2"),
            ("reihenfolge", ""),
            ("abrechnung", "yearly"),
            ("teil_von", ""),
            ("notiz", "bleibt stehen"),
        ];
        for entry in &mut fields {
            if entry.0 == field {
                entry.1 = value;
            }
        }
        let path = format!("/nebenkosten{create}");
        let answer = s.browser.post(&path, &fields).await.ok();
        assert_eq!(answer.errors(), message);
        let form = answer.form(&format!("/nebenkosten{create}"));
        assert_eq!(form.get("notiz"), "bleibt stehen");
    }

    let group = s
        .position(
            h.property,
            "Grundbesitzabgaben",
            "area",
            &[("abrechnung", "quarterly")],
        )
        .await;
    let group_id = group.to_string();
    let part = [("teil_von", group_id.as_str()), ("kostenart", "1")];
    let tax = s.position(h.property, "Grundsteuer", "area", &part).await;
    let water = [("zaehlerart", "Wasser"), ("mengeneinheit", "")];
    let water = s
        .position(h.property, "Wasser", "consumption", &water)
        .await;
    let twice = [("name", "Wasser"), ("schluessel", "area")];
    let answer = s.save(&page, &create, &twice).await;
    assert_eq!(answer.errors(), "Die Kostenposition Wasser gibt es schon.");

    let list = s.get(&page).await;
    assert!(row(&list, "Grundbesitzabgaben").contains("aufgeteilt | bei den Unterpositionen"));
    assert!(row(&list, "Grundsteuer").contains("Wohnfläche"));
    assert!(row(&list, "Wasser").contains("m³"));
    s.get("/").await.shows("3 Kostenpositionen, 0 Zähler.");

    // Nur eine Ebene
    let edit = |id: i32| format!("/positionen/{id}");
    let tax_id = tax.to_string();
    let answer = s
        .browser
        .post(
            &format!("/nebenkosten{}", edit(water)),
            &[
                ("name", "Wasser"),
                ("schluessel", "area"),
                ("abrechnung", "yearly"),
                ("teil_von", &tax_id),
            ],
        )
        .await
        .ok();
    assert_eq!(
        answer.errors(),
        "Grundsteuer ist selbst Unterposition. Es gibt nur eine Ebene."
    );
    for (id, parent, message) in [
        (
            water,
            water,
            "Eine Position kann nicht Teil von sich selbst sein.",
        ),
        (
            group,
            water,
            "Die Position hat selbst Unterpositionen und kann daher nicht Unterposition sein.",
        ),
    ] {
        let parent = parent.to_string();
        let fields = [
            ("name", "X"),
            ("schluessel", "area"),
            ("abrechnung", "yearly"),
            ("teil_von", parent.as_str()),
        ];
        let path = format!("/nebenkosten{}", edit(id));
        let answer = s.browser.post(&path, &fields).await.ok();
        assert_eq!(answer.errors(), message);
    }

    // Ändern: ohne Verbrauch entfällt die Zählerart
    let fields = [
        ("name", "Kaltwasser"),
        ("schluessel", "units"),
        ("notiz", "Stadtwerke"),
    ];
    s.save(&edit(water), &edit(water), &fields)
        .await
        .shows("Kostenposition Kaltwasser gespeichert.");
    let stored: String = s.db.get(&format!(
        "SELECT name || '|' || key || '|' || meter_kind || '|' || meter_unit || '|' || note
         FROM operating_costs.positions WHERE id = {water}"
    ));
    assert_eq!(stored, "Kaltwasser|units||m³|Stadtwerke");
    let path = edit(water);
    let answer = s.save(&path, &path, &[("name", "Grundsteuer")]).await;
    assert_eq!(
        answer.errors(),
        "Die Kostenposition Grundsteuer gibt es schon."
    );

    // Löschen erst nach dem Ankreuzen, die Belege gehen mit
    s.cost(h.property, water, "12", "01.01.2024", "31.12.2024")
        .await;
    let delete = format!("/nebenkosten{}/loeschen", edit(water));
    let mut form = s.get(&edit(water)).await.form(&delete);
    let answer = s.submit(&form).await;
    assert_eq!(
        answer.errors(),
        "Zum Löschen bitte „Mit allen Belegen löschen“ ankreuzen."
    );
    form.check("bestaetigt", "ja");
    s.submit(&form)
        .await
        .shows("Kostenposition Kaltwasser gelöscht.");
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.costs"),
        0
    );
    let gone = s.browser.get(&format!("/nebenkosten{}", edit(water))).await;
    assert_eq!(gone.status, 404);
}

#[tokio::test]
async fn suggests_positions_from_the_categories() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let page = format!("/objekte/{}", h.property);
    s.get(&page)
        .await
        .hides("Aus den Betriebskosten-Kategorien anlegen");
    for (name, cost_type) in [
        ("Grundsteuer", 1),
        ("Trinkwasser", 2),
        ("Abwasser", 3),
        ("Gas", 4),
        // Nach- und Rückzahlungen sind keine Kosten
        ("Abrechnung", 18),
    ] {
        let id = s.db.category(name, "Musterhaus", "operating_cost");
        s.db.run(&format!(
            "UPDATE rules.categories SET cost_type = {cost_type} WHERE id = {id}"
        ));
    }
    s.db.category("Fremd", "Anderes Haus", "operating_cost");
    let suggest = format!("/nebenkosten{page}/positionen/vorschlag");
    let form = s.get(&page).await.form(&suggest);
    let page = s.submit(&form).await;
    page.shows("4 Kostenpositionen aus den Kategorien angelegt. Bitte die Umlageschlüssel prüfen.");
    let stored: Vec<String> = s.db.list(
        "SELECT p.name || ' ' || key || ' ' || meter_kind || ' ' || sort || ' ' || c.name
         FROM operating_costs.positions p
         JOIN operating_costs.position_categories k ON k.position_id = p.id
         JOIN rules.categories c ON c.id = k.category_id ORDER BY sort",
    );
    assert_eq!(
        stored,
        [
            "Grundsteuer area  10 Grundsteuer",
            "Trinkwasser consumption Wasser 20 Trinkwasser",
            "Abwasser consumption Wasser 30 Abwasser",
            "Gas direct  40 Gas",
        ]
    );
    page.hides("Aus den Betriebskosten-Kategorien anlegen");
}

#[tokio::test]
async fn links_categories_with_positions() {
    let s = open(TestDb::with_sample_data()).await;
    s.db.run("UPDATE rules.purposes SET name = 'Kreditraten' WHERE code = 'installment'");
    let path = "/objekte/1/kategorien";
    let page = s.get(path).await;
    // Zwecke mit dem Namen und in der Reihenfolge aus category-rules
    let text = page.text();
    let at = |label: &str| {
        text.find(label)
            .unwrap_or_else(|| panic!("{label}: {text}"))
    };
    assert!(at("Kreditraten · Musterweg 1") < at("Erhaltungsaufwand · Musterweg 1"));
    assert!(at("Erhaltungsaufwand · Musterweg 1") < at("Finanzierung und Umbuchungen"));
    let form = page.form(&format!("/nebenkosten{path}"));
    // Grundsteuer (8) gehört zu Grundbesitzabgaben (1), Gas (11) zu Heizkosten (7)
    assert_eq!(values(&form, "k8"), ["1"]);
    assert_eq!(values(&form, "k11"), ["7"]);
    let mut form = form;
    form.uncheck("k11").check("k9", "6").check("k18", "11");
    s.submit(&form)
        .await
        .shows("Kategorien mit Kostenpositionen verknüpft.");
    let stored: Vec<String> = s.db.list(
        "SELECT category_id || '→' || position_id FROM operating_costs.position_categories
         WHERE category_id IN (9, 11, 18) ORDER BY category_id, position_id",
    );
    assert_eq!(stored, ["9→5", "9→6", "18→11"]);
    s.get(path).await.shows("1 verknüpft");

    let wrong = [("k9", "5"), ("k10", "99")];
    let page = s.browser.post(&format!("/nebenkosten{path}"), &wrong).await;
    assert!(page.ok().errors().contains("passt nicht zu diesem Objekt."),);
    let count = "SELECT count(*) FROM operating_costs.position_categories";
    assert_eq!(s.db.get::<i64>(count), 9, "nichts gespeichert");
    s.get("/objekte/2/kategorien")
        .await
        .shows("Noch keine Kostenpositionen.");
}

#[tokio::test]
async fn maintains_meters() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let page = format!("/objekte/{}", h.property);
    let create = format!("{page}/zaehler");
    for (field, value, message) in [
        ("einheit", "99", "Die Einheit gehört nicht zum Objekt."),
        ("art", "", "Bitte die Zählerart eintragen, z. B. Wasser."),
        ("eingebaut", "neulich", "Eingebaut"),
        ("ausgebaut", "32.01.2024", "Ausgebaut"),
        ("ausgebaut", "01.01.2020", "Ausgebaut liegt vor eingebaut."),
    ] {
        let ground = h.ground.to_string();
        let mut fields = vec![
            ("einheit", ground.as_str()),
            ("art", "Wasser"),
            ("name", "Küche"),
            ("eingebaut", "01.01.2021"),
            ("ausgebaut", ""),
        ];
        for entry in &mut fields {
            if entry.0 == field {
                entry.1 = value;
            }
        }
        let path = format!("/nebenkosten{create}");
        let answer = s.browser.post(&path, &fields).await.ok();
        assert!(answer.errors().contains(message), "{}", answer.errors());
        assert_eq!(answer.form(&path).get("name"), "Küche");
    }
    let unknown = s
        .browser
        .post("/nebenkosten/objekte/99/zaehler", &[("art", "Wasser")])
        .await;
    assert_eq!(unknown.status, 404);
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.meters"),
        0
    );

    let main = s.meter(h.property, "", "Wasser", "Hausanschluss").await;
    let kitchen = s
        .meter(h.property, &h.ground.to_string(), "Wasser", "Küche")
        .await;
    s.position(h.property, "Müllabfuhr", "units", &[]).await;
    s.get("/").await.shows("1 Kostenpositionen, 2 Zähler.");
    let path = format!("/zaehler/{kitchen}");
    let fields = [
        ("nummer", "W-7"),
        ("eingebaut", "01.03.2021"),
        ("notiz", "geeicht bis 2027"),
    ];
    let list = s.save(&path, &path, &fields).await;
    list.shows("Zähler gespeichert.");
    assert!(row(&list, "EG").len() > 5);
    list.shows("W-7");
    let answer = s.save(&path, &path, &[("ausgebaut", "01.01.2021")]).await;
    assert_eq!(answer.errors(), "Ausgebaut liegt vor eingebaut.");

    let path = format!("/zaehler/{main}");
    let delete = format!("/nebenkosten{path}/loeschen");
    let mut form = s.get(&path).await.form(&delete);
    let answer = s.submit(&form).await;
    assert_eq!(
        answer.errors(),
        "Zum Löschen bitte „Mit allen Ablesungen löschen“ ankreuzen."
    );
    form.check("bestaetigt", "ja");
    s.submit(&form).await.shows("Zähler gelöscht.");
    let gone = s.browser.get(&format!("/nebenkosten{path}")).await;
    assert_eq!(gone.status, 404);
}

#[tokio::test]
async fn records_readings() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let p = h.property;
    s.get(&format!("/objekte/{p}/ablesungen"))
        .await
        .shows("Noch keine Zähler.");
    let kitchen = s.meter(p, &h.ground.to_string(), "Wasser", "Küche").await;
    let bath = s.meter(p, &h.upper.to_string(), "Wasser", "Bad").await;
    s.db.run(&format!(
        "UPDATE operating_costs.meters SET installed = '2023-01-01', removed = '2025-06-30'
         WHERE id = {bath}"
    ));
    s.read(p, "31.12.2023", &[(kitchen, "100,5"), (bath, "50")])
        .await
        .shows("Ablesung vom 31.12.2023 gespeichert (2 Stände geändert).");
    s.read(p, "31.12.2024", &[(kitchen, "180"), (bath, "95")])
        .await;

    let errors = |page: Page| page.errors();
    for (date, reading, message) in [
        ("", (kitchen, "1"), "Stichtag fehlt."),
        ("30.06.2024", (kitchen, "viel"), "EG · Wasser Küche"),
        (
            "30.06.2024",
            (kitchen, "123.456"),
            "„123.456“ kann 123,456 oder 123456 heißen.",
        ),
        (
            "30.06.2024",
            (kitchen, "90"),
            "ist kleiner als am 31.12.2023",
        ),
        (
            "30.06.2024",
            (kitchen, "200"),
            "ist kleiner als am 30.06.2024",
        ),
        ("31.12.2022", (bath, "10"), "liegt vor dem Einbau."),
        ("01.07.2025", (bath, "99"), "liegt nach dem Ausbau."),
    ] {
        let text = errors(s.read(p, date, &[reading]).await);
        assert!(text.contains(message), "{date} {reading:?}: {text}");
    }
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.readings"),
        4
    );

    // Ein Stichtag lässt sich ändern und wieder löschen, leere Felder entfernen den Stand
    let edit = format!("/objekte/{p}/ablesungen?datum=2024-12-31");
    let page = s.get(&edit).await;
    page.shows("Ablesung vom Stichtag ändern");
    let save = format!("/nebenkosten/objekte/{p}/ablesungen");
    let mut form = page.form(&save);
    assert_eq!(form.get(&format!("z{kitchen}")), "180");
    form.set(&format!("z{kitchen}"), "181")
        .set(&format!("z{bath}"), "");
    s.submit(&form).await.shows("(2 Stände geändert)");
    let table = s.get(&format!("/objekte/{p}/ablesungen")).await;
    assert_eq!(table.row("31.12.2024")[1..], ["181", ""]);
    let page = s.get(&edit).await;
    s.submit(&page.form(&format!("{save}/loeschen")))
        .await
        .shows("1 Stände vom 31.12.2024 gelöscht.");
    let left: Vec<String> =
        s.db.list("SELECT read_on::text FROM operating_costs.readings ORDER BY meter_id");
    assert_eq!(left, ["2023-12-31", "2023-12-31"]);
}

#[tokio::test]
async fn exchanges_readings_as_a_file() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let path = format!("/nebenkosten/objekte/{}/ablesungen", h.property);
    let import = format!("{path}/import");
    let file = "einheit;zaehlerart;zaehler;nummer;datum;stand\n\
                EG;Wasser;Küche;W-1;31.12.2023;100,5\n\
                EG;Wasser;Küche;W-1;2024-12-31;180\n\
                Hauptzähler;Wasser;;;31.12.2024;900\n";
    let page = s.browser.upload(&import, "staende.csv", file.as_bytes());
    let page = page.await.ok();
    page.shows("Stände: 3 neu oder geändert.")
        .shows("2 Zähler neu angelegt.");
    let page = s.browser.upload(&import, "staende.csv", file.as_bytes());
    page.await
        .ok()
        .shows("Stände: 3 unverändert.")
        .hides("angelegt");

    // Export und Import sind umkehrbar, auch in ein leeres Objekt
    let csv = s.browser.get(&format!("{path}/export")).await;
    assert_eq!(
        csv.csv()[1..],
        [
            ["EG", "Wasser", "Küche", "W-1", "2023-12-31", "100,50"],
            ["EG", "Wasser", "Küche", "W-1", "2024-12-31", "180,00"],
            ["", "Wasser", "", "", "2024-12-31", "900,00"],
        ]
    );
    let json = s.browser.get(&format!("{path}/export?format=json")).await;
    s.db.run("DELETE FROM operating_costs.meters");
    let json = json.html();
    let page = s
        .browser
        .upload(&import, "staende.json", json.as_bytes())
        .await;
    page.ok().shows("Stände: 3 neu oder geändert.");
    assert_eq!(
        s.browser.get(&format!("{path}/export")).await.html(),
        csv.html()
    );

    // Alles oder nichts
    let wrong = "einheit;zaehlerart;zaehler;nummer;datum;stand\n\
                 EG;Wasser;Küche;W-1;30.06.2025;200\n\
                 Dach;Wasser;;;31.12.2024;1\n\
                 EG;;;;31.12.2024;1\n\
                 EG;Wasser;Küche;W-1;morgen;1\n\
                 EG;Wasser;Küche;W-1;31.12.2026;\n\
                 EG;Wasser;Küche;W-1;31.12.2027;10\n\
                 EG;Wasser;Küche;W-1;31.12.2028;1.234\n";
    let page = s.browser.upload(&import, "staende.csv", wrong.as_bytes());
    let errors = page.await.ok().errors();
    for message in [
        "Zeile 3: Einheit „Dach“ gibt es im Objekt nicht.",
        "Zeile 4: zaehlerart fehlt",
        "Zeile 5: ",
        "Zeile 6: stand fehlt",
        "Zeile 8: „1.234“ kann 1,234 oder 1234 heißen.",
    ] {
        assert!(errors.contains(message), "{message} fehlt in {errors}");
    }
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.readings"),
        3
    );
    let falling = "einheit;zaehlerart;zaehler;nummer;datum;stand\n\
                   EG;Wasser;Küche;W-1;31.12.2027;10\n";
    let page = s.browser.upload(&import, "staende.csv", falling.as_bytes());
    let errors = page.await.ok().errors();
    assert!(errors.contains("ist kleiner als am"), "{errors}");
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.readings"),
        3
    );
}

/// Hat die Zählerverwaltung Zähler für das Objekt, gelten nur noch deren Stände
#[tokio::test]
async fn uses_the_meters_of_the_meters_service() {
    let s = open(TestDb::with_sample_data()).await;
    s.get("/").await.shows("11 Kostenpositionen, 6 Zähler.");
    let page = s.get("/objekte/1").await;
    page.shows("Die Zähler dieses Objekts stehen in der Zählerverwaltung.")
        .hides("Zähler hinzufügen");
    assert!(row(&page, "EG links").contains("m²"));
    let answer = s.browser.get("/nebenkosten/objekte/1/ablesungen").await;
    assert_eq!(answer.redirect(), "/zaehler/objekte/1#ablesen");
    // Ohne Zähler dort gelten die eigenen
    s.get("/objekte/2/ablesungen")
        .await
        .shows("Noch keine Zähler.");
    s.db.lock("meters");
    s.get("/objekte/1").await.shows("Zähler hinzufügen");
    s.browser
        .get(START)
        .await
        .ok()
        .shows("11 Kostenpositionen, 0 Zähler.");
}

/// Was der Mieter selbst mit dem Versorger abrechnet, zählt in der Abrechnung nicht mit
#[tokio::test]
async fn ignores_meters_with_a_contract_of_the_tenant() {
    let s = open(TestDb::with_sample_data()).await;
    s.db.run(
        "INSERT INTO meters.meters (property_id, unit_id, kind, own_contract) VALUES
             (1, 1, 'Stromzähler', true), (2, (SELECT min(id) FROM properties.units
                                               WHERE property_id = 2), 'Stromzähler', true)",
    );
    s.get("/").await.shows("11 Kostenpositionen, 6 Zähler.");
    s.get("/objekte/1").await.hides("Stromzähler");
    // Nur solche Zähler: Das Objekt hat hier keine
    s.get("/objekte/2").await.shows("Zähler hinzufügen");
    // Dieses Image kann vor dem neuen von meters laufen
    s.db.run("ALTER TABLE meters.meters DROP COLUMN own_contract");
    s.get("/objekte/1").await.shows("Stromzähler");
}
