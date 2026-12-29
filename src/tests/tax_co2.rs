//! Steuerbescheinigung für die Mieter, CO₂-Kosten und Vergleich mit dem Vorjahr

use super::{open, row, statements::year};
use common::testing::{Page, TestDb};

/// Text ohne geschützte Leerzeichen, wie er in den Erwartungen steht
fn plain(text: &str) -> String {
    text.replace('\u{a0}', " ")
}

/// Zeile der Steuerbescheinigung: Kosten und Arbeitskosten
fn labor(page: &Page, name: &str) -> String {
    let rows = page.rows();
    let found = rows
        .iter()
        .filter(|row| row[0].starts_with(name))
        .find(|row| row.len() == 5 && row[1].contains("Handwerkerleistung"));
    plain(&found.unwrap_or_else(|| panic!("{name} fehlt: {rows:?}"))[3..].join(" | "))
}

#[tokio::test]
async fn certifies_the_labor_costs() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let p = y.house.property;
    let garden = s
        .position(p, "Gartenpflege", "area", &[("kostenart", "10")])
        .await;
    let chimney = s
        .position(p, "Schornsteinfeger", "units", &[("kostenart", "12")])
        .await;
    s.cost(p, garden, "366", "01.01.2024", "31.12.2024").await;
    let first = s.cost(p, chimney, "100", "01.01.2024", "31.12.2024").await;
    let second = s.cost(p, chimney, "50", "01.01.2024", "31.12.2024").await;
    let cost = format!("/kosten/{first}");
    s.save(&cost, &cost, &[("arbeitskosten", "73,20")])
        .await
        .shows("gespeichert.");
    let mut wrong = s.get(&cost).await.form(&format!("/nebenkosten{cost}"));
    assert_eq!(wrong.get("arbeitskosten"), "73,20");
    wrong.set("arbeitskosten", "100,01");
    s.submit(&wrong)
        .await
        .shows("Die Arbeitskosten sind höher als der Betrag.");

    // Vorgeschlagen, aber noch nicht im Schreiben
    let page = y.page(&s).await;
    page.shows("6 prüfen")
        .shows("bis dahin fehlt dort Gartenpflege, Schornsteinfeger.");
    assert_eq!(labor(&page, "Gartenpflege"), "366,00 € | 366,00 €");
    assert_eq!(
        labor(&page, "Schornsteinfeger"),
        "150,00 € | 73,20 € fehlt bei Beleg 1"
    );
    assert!(
        page.links()
            .contains(&format!("/nebenkosten/kosten/{second}"))
    );
    assert_eq!(labor(&page, "Heizkosten"), "1.270,00 € | ");
    let generate = y.at("/erzeugen");
    s.submit(&page.form(&generate))
        .await
        .shows("3 Schreiben erzeugt.");
    let tex = y.tex(&s, y.house.erika).await;
    assert!(!tex.contains("35a"));

    let action = y.at("/bescheinigung");
    let mut form = page.form(&action);
    form.set(&format!("anteil_{garden}"), "101");
    s.submit(&form)
        .await
        .shows("Nicht gespeichert. Gartenpflege:");
    form.set(&format!("anteil_{garden}"), "50 %");
    let page = s.submit(&form).await;
    page.shows("Die Steuerbescheinigung liegt neu erzeugten Schreiben bei.")
        .shows("liegt den Schreiben bei")
        .shows("veraltet")
        .hides("bis dahin fehlt");
    assert_eq!(labor(&page, "Gartenpflege"), "366,00 € | 183,00 €");
    s.submit(&page.form(&generate)).await.hides("veraltet");

    // Erika: 60 von 100 m² und eine von zwei Wohnungen, das ganze Jahr
    let tex = plain(&y.tex(&s, y.house.erika).await);
    for expected in [
        "Bescheinigung nach §~35a EStG",
        "Gartenpflege & 366,00~\\euro{} & 183,00~\\euro{} & 183,00~\\euro{} & 109,80~\\euro{}",
        "Schornsteinfeger & 150,00~\\euro{} & 76,80~\\euro{} & 73,20~\\euro{} & 36,60~\\euro{}",
    ] {
        assert!(tex.contains(expected), "{expected} fehlt: {tex}");
    }
    let english = y.tex(&s, y.house.emily).await;
    assert!(english.contains("Certificate under §~35a EStG"));

    // Abgewählt bleibt abgewählt, auch wenn die Einstellungen gespeichert werden
    let mut form = y.page(&s).await.form(&action);
    form.uncheck("beilegen");
    s.submit(&form)
        .await
        .shows("ohne Steuerbescheinigung")
        .shows("liegt nicht bei");
    let settings = format!("/abrechnungen/{}/einstellungen", y.statement);
    s.save(&settings, &settings, &[])
        .await
        .shows("liegt nicht bei");
    assert_eq!(
        s.db.list::<String>(
            "SELECT concat_ws(' ', name, labor_kind, labor_percent)
             FROM operating_costs.positions WHERE labor_kind <> 'none' ORDER BY name"
        ),
        ["Gartenpflege household 50.00", "Schornsteinfeger craft"]
    );
}

#[tokio::test]
async fn divides_the_co2_costs() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    y.page(&s).await.hides("CO₂");
    let property = format!("/objekte/{}", y.house.property);
    let action = format!("{property}/co2");
    let heating = y.heating.to_string();
    s.save(
        &property,
        &action,
        &[("brennstoff", "gas"), ("position", &heating)],
    )
    .await
    .shows("Emissionen und Kosten kommen in die Abrechnung");
    let form = s
        .get(&property)
        .await
        .form(&format!("/nebenkosten{action}"));
    assert_eq!(
        (form.get("brennstoff"), form.get("position")),
        ("gas", heating.as_str())
    );

    let page = y.page(&s).await;
    page.shows("um 3 % kürzen (§ 7 Abs. 4 CO2KostAufG)");
    let co2 = y.at("/co2");
    let save = async |fields: &[(&str, &str)]| {
        let mut form = y.page(&s).await.form(&co2);
        for (name, value) in fields {
            form.set(name, value);
        }
        s.submit(&form).await
    };
    save(&[("stand", "messdienst")])
        .await
        .hides("um 3 % kürzen")
        .shows("vom Messdienst aufgeteilt");
    let page = save(&[("stand", "ja")]).await;
    assert!(
        page.errors()
            .contains("Emissionen in kg und Kosten in € fehlen")
    );

    // 2.400 kg auf 100 m² sind 24 kg: 30 % von 150 € trägt der Vermieter, verteilt nach
    // Heizkosten von 700, 300, 250 und 20 €
    let page = save(&[("emissionen", "2.400"), ("kosten", "100+50")]).await;
    assert_eq!(page.errors(), "");
    page.shows("22 bis unter 27 kg im Jahr")
        .shows("30 % = 45,00");
    assert_eq!(page.stat("Kosten im Zeitraum"), "3.136,00 €");
    assert_eq!(page.stat("Auf Mieter verteilt"), "3.022,33 €");
    let row = plain(&row(&page, "CO₂-Kosten, Anteil"));
    assert!(
        row.contains("−44,29 €") || row.contains("-44,29 €"),
        "{row}"
    );

    let generate = y.at("/erzeugen");
    s.submit(&page.form(&generate))
        .await
        .shows("3 Schreiben erzeugt.");
    assert_eq!(
        s.db.list::<String>(
            "SELECT concat_ws(' ', split_part(tenant, ' ', 1), costs) FROM operating_costs.letters
             ORDER BY contract_id"
        ),
        ["Erika 1778.20", "Paul 659.28", "Emily 584.85"]
    );
    let tex = plain(&y.tex(&s, y.house.erika).await);
    for expected in [
        "Kohlendioxidkostenaufteilungsgesetz",
        "22 bis unter 27~kg",
        "Vermieter 30~\\%, Mieter 70~\\%",
        "82,68",
        "24,80",
        "57,88",
    ] {
        assert!(tex.contains(expected), "{expected} fehlt: {tex}");
    }
    let page = format!("/schreiben/{}", y.letter(&s, y.house.erika));
    s.get(&page)
        .await
        .shows("CO₂-Kosten, Anteil des Vermieters");

    // Denkmalschutz halbiert, ein Nichtwohngebäude braucht keine Emissionen
    s.save(&property, &action, &[("beschraenkung", "one")])
        .await;
    y.page(&s).await.shows("15 % = 22,50").shows("veraltet");
    let other = [("beschraenkung", "none"), ("gebaeude", "andere")];
    s.save(&property, &action, &other).await;
    y.page(&s)
        .await
        .shows("50 % = 75,00")
        .hides("Emissionen in kg");
    s.save(&property, &action, &[("brennstoff", "")])
        .await
        .shows("hier nicht aufgeteilt");
    y.page(&s).await.hides("CO₂");
}

#[tokio::test]
async fn compares_with_the_year_before() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    y.page(&s).await.hides("Vorjahr");
    let p = y.house.property;
    let position = |name: &str| -> i32 {
        s.db.get(&format!(
            "SELECT id FROM operating_costs.positions WHERE name = '{name}'"
        ))
    };
    s.cost(
        p,
        position("Grundsteuer"),
        "1.250",
        "01.01.2025",
        "31.12.2025",
    )
    .await;
    s.cost(p, position("Müllabfuhr"), "380", "01.01.2025", "31.12.2025")
        .await;
    let insurance = s.position(p, "Versicherung", "area", &[]).await;
    s.cost(p, insurance, "90", "01.01.2025", "31.12.2025").await;
    let new = format!("/abrechnungen/neu?objekt={p}");
    let form = s.get(&new).await.form("/nebenkosten/abrechnungen/neu");
    assert_eq!((form.get("von"), form.get("bis")), ("01/2025", "12/2025"));
    let page = s.submit(&form).await;
    page.shows("Vorjahr: 01.01.2024 – 31.12.2024");
    let rows = page.rows();
    // Die Summe fasst Position und Schlüssel in einer Zelle zusammen
    let change = |name: &str, first: usize| {
        let row = rows
            .iter()
            .find(|row| row[0] == name && row.len() == 6 + first)
            .unwrap_or_else(|| panic!("{name} fehlt: {rows:#?}"));
        plain(&row[first..first + 3].join(" | "))
    };
    let changes = [
        change("Grundsteuer", 2),
        change("Müllabfuhr", 2),
        change("Wasser", 2),
        change("Versicherung", 2),
        change("Summe", 1),
    ];
    assert_eq!(
        changes,
        [
            "1.250,00 € | 1.000,00 € | +25 %",
            "380,00 € | 366,00 € | +4 %",
            "0,00 € | 500,00 € | entfallen",
            "90,00 € | 0,00 € | neu",
            "1.720,00 € | 3.136,00 € | −45 %",
        ]
    );
}
