//! Belege: von Hand, aus den Umsätzen, Export und Import, Aufteilung einer Sammelposition

use super::{Service, house, open, row};
use common::{session::encode, testing::TestDb};

const LIST: &str = "/objekte/1/kosten";

/// Belege-Seite des Beispielobjekts für das letzte abgeschlossene Kalenderjahr
fn last_year(s: &Service, more: &str) -> String {
    let year: i32 =
        s.db.get("SELECT extract(year FROM current_date)::integer - 1");
    format!("{LIST}?von={year}-01-01&bis={year}-12-31{more}")
}

fn costs(s: &Service) -> i64 {
    s.db.get("SELECT count(*) FROM operating_costs.costs")
}

#[tokio::test]
async fn records_costs_by_hand() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let p = h.property;
    let list = format!("/objekte/{p}/kosten");
    let new = format!("{list}/neu");
    s.get(&list).await.shows("Noch keine Kostenpositionen.");
    let tax = s.position(p, "Grundsteuer", "area", &[]).await;
    let waste = [("abrechnung", "half_yearly")];
    let waste = s.position(p, "Müllabfuhr", "units", &waste).await;

    let page = s.browser.post(&format!("/nebenkosten{new}"), &[]).await;
    let errors = page.ok().errors();
    for message in [
        "Bitte die Kostenposition wählen.",
        "Bitte den Betrag eintragen.",
        "Leistung von fehlt.",
        "Leistung bis fehlt.",
    ] {
        assert!(errors.contains(message), "{message} fehlt in {errors}");
    }
    let tax_id = tax.to_string();
    let wrong = [
        ("position", tax_id.as_str()),
        ("betrag", "(237*2,11+156,6)*1,07"),
        ("von", "31.12.2024"),
        ("bis", "01.01.2024"),
        ("notiz", "Bescheid 7"),
    ];
    let page = s.save(&new, &new, &wrong).await;
    assert_eq!(
        page.errors(),
        "Das Ende der Leistung liegt vor ihrem Anfang."
    );
    page.shows("= 702,64 €");
    let mut form = page.form(&format!("/nebenkosten{new}"));
    assert_eq!(form.get("notiz"), "Bescheid 7");
    form.set("von", "01.01.2024").set("bis", "31.12.2024");

    // Außerhalb der angezeigten zwölf Monate gibt es einen Hinweis
    let page = s.submit(&form).await;
    page.shows("Beleg Grundsteuer über 702,64 € gespeichert.")
        .shows("Sein Leistungszeitraum liegt außerhalb des angezeigten Zeitraums.");
    let year = format!("{list}?von=2024-01-01&bis=2024-12-31");
    let page = s.get(&year).await;
    assert_eq!(
        row(&page, "01.01.2024 – 31.12.2024"),
        "Grundsteuer | 01.01.2024 – 31.12.2024 | 702,64 € | ganz | \
         (237*2,11+156,6)*1,07 Bescheid 7"
    );
    assert!(row(&page, "Grundsteuer").ends_with("| 1 | ganz | 702,64 €"));
    assert!(row(&page, "Müllabfuhr").contains("kein Beleg"));

    // Der nächste Beleg schließt im Takt der Position an
    s.cost(p, waste, "100", "01.01.2024", "30.06.2024").await;
    let next = s
        .get(&format!("{new}?position={waste}"))
        .await
        .form(&format!("/nebenkosten{new}"));
    assert_eq!(
        [next.get("von"), next.get("bis")],
        ["01.07.2024", "31.12.2024"]
    );
    let mut next = next;
    next.set("betrag", "120")
        .press("Speichern und nächsten erfassen");
    let page = s.submit(&next).await;
    page.shows("Beleg Müllabfuhr über 120,00 € gespeichert.");
    assert!(page.path.starts_with(&format!("/nebenkosten{new}")));

    // Anteilig nach Tagen: vom ersten Halbjahr (182 Tage) liegen 91 im ersten Quartal
    let page = s
        .get(&format!("{list}?von=2024-01-01&bis=2024-03-31"))
        .await;
    assert!(row(&page, "Müllabfuhr").ends_with("| 1 | ganz | 50,00 €"));
    let page = s
        .get(&format!(
            "{list}?von=2024-04-01&bis=2025-03-31&position={waste}"
        ))
        .await;
    assert!(row(&page, "Müllabfuhr").contains("| 2 | 275 von 365 Tagen |"));
    page.hides("Bescheid 7");

    // Ändern und löschen
    let id: i32 = s.db.get("SELECT min(id) FROM operating_costs.costs");
    let edit = format!("/kosten/{id}");
    let page = s.save(&edit, &edit, &[("betrag", "")]).await;
    assert_eq!(page.errors(), "Bitte den Betrag eintragen.");
    s.save(&edit, &edit, &[("betrag", "700"), ("notiz", "geändert")])
        .await
        .shows("Beleg über 700,00 € gespeichert.");
    let stored: String = s.db.get(&format!(
        "SELECT amount || '|' || formula || '|' || note FROM operating_costs.costs WHERE id = {id}"
    ));
    assert_eq!(stored, "700.00||geändert");
    let delete = format!("/nebenkosten{edit}/loeschen");
    s.submit(&s.get(&edit).await.form(&delete))
        .await
        .shows("Beleg über 700,00 € gelöscht.")
        .hides("Der Umsatz wird wieder vorgeschlagen.");
    let gone = s.browser.get(&format!("/nebenkosten{edit}")).await;
    assert_eq!(gone.status, 404);
}

#[tokio::test]
async fn takes_costs_from_the_bookings() {
    let s = open(TestDb::with_sample_data()).await;
    // Alle Umsätze des Vorjahres sind Belege; ohne sie werden sie wieder vorgeschlagen
    s.db.run("DELETE FROM operating_costs.costs");
    let list = last_year(&s, "");
    let page = s.get(&list).await;
    page.shows("die noch kein Beleg sind.");
    let open_bookings = page
        .links()
        .iter()
        .filter(|l| l.contains("umsatz="))
        .count();
    let take = page.link("/nebenkosten/objekte/1/kosten/neu?umsatz=");
    let form = s.browser.get(&take).await.ok();
    let form = form.form("/nebenkosten/objekte/1/kosten/neu");
    assert!(!form.get("betrag").is_empty() && !form.get("notiz").is_empty());
    s.submit(&form).await.shows("gespeichert.");
    let again = s.submit(&form).await;
    assert_eq!(again.errors(), "Dieser Umsatz ist schon ein Beleg.");
    assert_eq!(costs(&s), 1);

    // Ignorieren und wieder vorschlagen
    let page = s.get(&list).await;
    let ignore = page
        .forms()
        .into_iter()
        .find(|f| f.action.ends_with("/ignorieren"))
        .unwrap();
    let page = s.submit(&ignore).await;
    page.shows("Umsatz wird nicht mehr vorgeschlagen.");
    let page = s.get(&last_year(&s, "&ignoriert=ja")).await;
    page.shows("Ignorierte Umsätze");
    let restore = page
        .forms()
        .into_iter()
        .find(|f| f.action.ends_with("/vorschlagen"))
        .unwrap();
    s.submit(&restore)
        .await
        .shows("Umsatz wird wieder vorgeschlagen.")
        .shows("Nichts offen.");

    // Alle auf einmal, der Rest der Kette folgt der Abrechnungsart
    let action = "/nebenkosten/objekte/1/kosten/alle-uebernehmen";
    let page = s.submit(&s.get(&list).await.form(action)).await;
    page.shows(&format!("{} Belege über zusammen", open_bookings - 1));
    assert_eq!(costs(&s), open_bookings as i64);
    page.shows("Nichts offen.");
    let quarters: i64 = s.db.get(
        "SELECT count(*) FROM operating_costs.costs
         WHERE position_id = 5 AND service_to = (service_from + interval '3 months')::date - 1",
    );
    let all: i64 =
        s.db.get("SELECT count(*) FROM operating_costs.costs WHERE position_id = 5");
    assert!(all > 0 && quarters == all, "{quarters} von {all}");

    // Verstellte Zeiträume rückt „neu bestimmen“ zurecht
    let action = "/nebenkosten/objekte/1/kosten/zeitraeume";
    let form = s.get(&list).await.form(action);
    s.submit(&form)
        .await
        .shows("Alle Leistungszeiträume stimmen schon.");
    s.db.run(
        "UPDATE operating_costs.costs SET service_from = service_from - 40
         WHERE position_id = 9 AND id = (SELECT max(id) FROM operating_costs.costs
                                         WHERE position_id = 9)",
    );
    let form = s.get(&last_year(&s, "&position=9")).await.form(action);
    s.submit(&form)
        .await
        .shows("1 Leistungszeiträume neu bestimmt.");

    // Löschen gibt den Umsatz wieder frei
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.costs");
    let delete = format!("/nebenkosten/kosten/{id}/loeschen");
    let page = s.get(&format!("/kosten/{id}")).await;
    s.submit(&page.form(&delete))
        .await
        .shows("Der Umsatz wird wieder vorgeschlagen.");
}

#[tokio::test]
async fn leaves_ambiguous_bookings_open() {
    let s = open(TestDb::with_sample_data()).await;
    s.db.run(
        "DELETE FROM operating_costs.costs;
         INSERT INTO operating_costs.position_categories VALUES (6, 9)",
    );
    let action = "/nebenkosten/objekte/1/kosten/alle-uebernehmen";
    let page = s
        .submit(&s.get(&last_year(&s, "")).await.form(action))
        .await;
    page.shows("Umsätze sind noch offen, weil ihre Kategorie mehreren Positionen zugeordnet ist.")
        .shows("Wasser / Abwasser");
    let water: i64 =
        s.db.get("SELECT count(*) FROM operating_costs.costs WHERE position_id = 5");
    assert_eq!(water, 0);

    s.db.run("DELETE FROM operating_costs.position_categories");
    s.get(LIST)
        .await
        .shows("Keine Kostenposition hat eine Kategorie.");
    // Kein Sprung auf fremde Seiten nach dem Ignorieren
    for target in [
        "https://example.org/",
        "/nebenkosten//example.org",
        "/eingang/",
    ] {
        let answer = s
            .browser
            .post("/nebenkosten/umsaetze/1/ignorieren", &[("zurueck", target)])
            .await;
        let notice = encode("Umsatz wird nicht mehr vorgeschlagen.");
        assert_eq!(answer.redirect(), format!("/nebenkosten/?hinweis={notice}"));
    }
    let wrong = s
        .browser
        .post("/nebenkosten/umsaetze/abc/ignorieren", &[])
        .await;
    assert_eq!(wrong.status, 404);
}

#[tokio::test]
async fn exchanges_costs_as_a_file() {
    let s = open(TestDb::with_sample_data()).await;
    let export = format!("/nebenkosten{LIST}/export");
    let import = format!("/nebenkosten{LIST}/import");
    let before = costs(&s);
    let csv = s.browser.get(&export).await;
    assert_eq!(csv.csv().len() as i64, before + 1);
    let json = s.browser.get(&format!("{export}?format=json")).await.html();
    let page = s.browser.upload(&import, "belege.json", json.as_bytes());
    page.await
        .ok()
        .shows(&format!("Belege: {before} schon vorhanden."));
    s.db.run("DELETE FROM operating_costs.costs");
    let page = s
        .browser
        .upload(&import, "belege.csv", csv.html().as_bytes())
        .await;
    page.ok().shows(&format!("Belege: {before} neu."));
    let mut sorted = [csv.csv(), s.browser.get(&export).await.csv()];
    sorted.iter_mut().for_each(|rows| rows.sort());
    assert_eq!(sorted[0], sorted[1]);

    let wrong = "position;von;bis;betrag;rechnung;notiz\n\
                 Gartenpflege;01.01.2020;31.12.2020;;60*2;neu\n\
                 ;01.01.2020;31.12.2020;5;;\n\
                 Aufzug;01.01.2020;31.12.2020;5;;\n\
                 Wasser;01.01.2020;;fünf;;\n";
    let page = s
        .browser
        .upload(&import, "belege.csv", wrong.as_bytes())
        .await
        .ok();
    let errors = page.errors();
    for message in [
        "Zeile 3: position fehlt",
        "Zeile 4: Kostenposition „Aufzug“ gibt es nicht. Bitte zuerst anlegen.",
        "Zeile 5: ",
        "Leistung bis fehlt.",
    ] {
        assert!(errors.contains(message), "{message} fehlt in {errors}");
    }
    assert_eq!(costs(&s), before, "alles oder nichts");
    let right = wrong.lines().take(2).collect::<Vec<_>>().join("\n");
    let page = s.browser.upload(&import, "belege.csv", right.as_bytes());
    page.await.ok().shows("Belege: 1 neu.");
    let stored: String = s
        .db
        .get("SELECT amount || ' ' || formula FROM operating_costs.costs ORDER BY id DESC LIMIT 1");
    assert_eq!(stored, "120.00 60*2");
}

/// Ein Beleg der Sammelposition lässt sich von Hand auf ihre Unterpositionen aufteilen
#[tokio::test]
async fn splits_a_cost_between_sub_positions() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let p = h.property;
    let group = s.position(p, "Grundbesitzabgaben", "area", &[]).await;
    let parent = group.to_string();
    let part = [("teil_von", parent.as_str())];
    let tax = s.position(p, "Grundsteuer", "area", &part).await;
    let street = s.position(p, "Straßenreinigung", "area", &part).await;
    let first = s.cost(p, group, "300", "01.01.2024", "31.03.2024").await;
    let second = s.cost(p, group, "300", "01.04.2024", "30.06.2024").await;
    let year = format!("/objekte/{p}/kosten?von=2024-01-01&bis=2024-12-31");
    let page = s.get(&year).await;
    page.shows("2 von 2 nicht aufgeteilt")
        .shows("Aufteilung fehlt")
        .shows("kein Anteil an Grundbesitzabgaben");

    let path = format!("/kosten/{first}");
    let action = format!("{path}/aufteilung");
    let (tax_field, street_field) = (format!("betrag_{tax}"), format!("betrag_{street}"));
    for (tax_share, street_share, message) in [
        ("", "", "Bitte die Beträge der Unterpositionen eintragen."),
        (
            "200",
            "101",
            "Die Beträge ergeben 301,00 €, der Beleg nur 300,00 €.",
        ),
        (
            "-200",
            "",
            "Das Vorzeichen passt nicht zum Beleg über 300,00 €.",
        ),
        ("viel", "", "Grundsteuer"),
    ] {
        let fields = [
            (tax_field.as_str(), tax_share),
            (street_field.as_str(), street_share),
        ];
        let page = s.save(&path, &action, &fields).await;
        let text = page.text();
        assert!(text.contains("Nicht gespeichert."), "{text}");
        assert!(text.contains(message), "{message} fehlt in {text}");
    }
    let fields = [(tax_field.as_str(), "200"), (street_field.as_str(), "90")];
    s.save(&path, &action, &fields)
        .await
        .shows("Aufteilung gespeichert.")
        .shows("10,00 € werden nicht umgelegt.")
        .shows("Sie gilt auch für 1 weitere Belege über dieselbe Summe.");
    let page = s.get(&year).await;
    page.hides("von 2 nicht aufgeteilt");
    assert!(row(&page, "Grundsteuer").ends_with("400,00 €"));
    assert!(row(&page, "Straßenreinigung").ends_with("180,00 €"));
    assert!(row(&page, "Grundbesitzabgaben").ends_with("20,00 €"));
    // Für andere Services steht je Beleg, was welche Position bekommt
    let parts = |s: &Service| -> Vec<String> {
        s.db.list(
            "SELECT cost_id || ' ' || coalesce(position_id::text, '-') || ' ' || round(amount, 2)
             FROM operating_costs.cost_parts ORDER BY cost_id, position_id NULLS LAST",
        )
    };
    assert_eq!(
        parts(&s),
        [
            format!("{first} {tax} 200.00"),
            format!("{first} {street} 90.00"),
            format!("{first} - 10.00"),
            format!("{second} {tax} 200.00"),
            format!("{second} {street} 90.00"),
            format!("{second} - 10.00"),
        ]
    );
    let mut form = s.get(&path).await.form(&format!("/nebenkosten{action}"));
    form.press("Eigene Aufteilung entfernen");
    s.submit(&form).await;
    s.get(&year).await.shows("2 von 2 nicht aufgeteilt");
}
