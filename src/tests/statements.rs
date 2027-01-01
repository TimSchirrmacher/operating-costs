//! Abrechnungen, ihre Schreiben, die neue Vorauszahlung und der Versand

use super::{House, Service, house, open, open_with, row, values};
use crate::due;
use common::testing::{Form, Page, TestDb, latex};

/// Abrechnung 2024 des Musterhauses, alles über die Formulare eingegeben. Von Hand gerechnet:
///
/// | | EG, Erika | OG, Paul (bis Juni) | OG, leer (Juli) | OG, Emily (ab August) |
/// |---|---|---|---|---|
/// | Grundsteuer 1.000 € nach m² | 600,00 | 198,91 | 33,88 | 167,21 |
/// | Müllabfuhr 366 € je Einheit | 183,00 | 91,00 | 15,50 | 76,50 |
/// | Wasser 500 € für 125 m³ | 320,00 | 80,00 | 0,00 | 100,00 |
/// | Heizkosten als Einzelbetrag | 700,00 | 300,00 | 20,00 | 250,00 |
pub(super) struct Year {
    pub(super) house: House,
    pub(super) statement: i32,
    pub(super) heating: i32,
}

pub(super) async fn year(s: &Service) -> Year {
    let house = house(&s.db);
    let p = house.property;
    let tax = s.position(
        p,
        "Grundsteuer",
        "area",
        &[("kostenart", "1"), ("reihenfolge", "10")],
    );
    let tax = tax.await;
    let waste = [("kostenart", "8"), ("reihenfolge", "20")];
    let waste = s.position(p, "Müllabfuhr", "units", &waste).await;
    let water = [
        ("zaehlerart", "Wasser"),
        ("kostenart", "2"),
        ("reihenfolge", "30"),
    ];
    let water = s.position(p, "Wasser", "consumption", &water).await;
    let heating = [("kostenart", "4"), ("reihenfolge", "40")];
    let heating = s.position(p, "Heizkosten", "direct", &heating).await;
    let kitchen = s
        .meter(p, &house.ground.to_string(), "Wasser", "Küche")
        .await;
    let bath = s.meter(p, &house.upper.to_string(), "Wasser", "Bad").await;
    s.read(p, "31.12.2023", &[(kitchen, "100"), (bath, "50")])
        .await;
    s.read(p, "30.06.2024", &[(bath, "70")]).await;
    s.read(p, "31.07.2024", &[(bath, "70")]).await;
    s.read(p, "31.12.2024", &[(kitchen, "180"), (bath, "95")])
        .await;
    s.cost(p, tax, "1.000,00", "01.01.2024", "31.12.2024").await;
    s.cost(p, waste, "183,00", "01.01.2024", "30.06.2024").await;
    s.cost(p, waste, "183,00", "01.07.2024", "31.12.2024").await;
    s.cost(p, water, "500", "01.01.2024", "31.12.2024").await;

    let new = format!("/abrechnungen/neu?objekt={p}");
    let mut form = s.get(&new).await.form("/nebenkosten/abrechnungen/neu");
    assert_eq!(
        values(&form, "einheit"),
        [house.ground.to_string(), house.upper.to_string()],
        "Wohnungen sind angekreuzt, die Garage nicht"
    );
    form.set("von", "01/2024").set("bis", "12/2024");
    s.submit(&form).await.shows("Abrechnung angelegt.");
    let statement = s.db.get("SELECT max(id) FROM operating_costs.statements");
    let year = Year {
        house,
        statement,
        heating,
    };
    let mut form = year.page(s).await.form(&year.at("/einzelbetraege"));
    for (tenant, amount) in [
        (year.house.erika, "700"),
        (year.house.paul, "300"),
        (year.house.emily, "200+50"),
    ] {
        let letter = year.letter(s, tenant);
        form.set(&format!("d{letter}_{heating}"), amount);
    }
    let empty = format!("v{}_2024-07-01_{heating}", year.house.upper);
    form.set(&empty, "20,00");
    s.submit(&form)
        .await
        .shows("Einzelbeträge gespeichert (3 Schreiben geändert).");
    year
}

impl Year {
    pub(super) fn at(&self, path: &str) -> String {
        format!("/nebenkosten/abrechnungen/{}{path}", self.statement)
    }

    pub(super) async fn page(&self, s: &Service) -> Page {
        s.browser.get(&self.at("")).await.ok()
    }

    pub(super) fn letter(&self, s: &Service, contract: i32) -> i32 {
        s.db.get(&format!(
            "SELECT id FROM operating_costs.letters
             WHERE statement_id = {} AND contract_id = {contract}",
            self.statement
        ))
    }

    /// Formular des Schreibens an diesen Mieter
    async fn letter_form(&self, s: &Service, contract: i32) -> Form {
        let path = format!("/schreiben/{}", self.letter(s, contract));
        s.get(&path).await.form(&format!("/nebenkosten{path}"))
    }

    pub(super) async fn tex(&self, s: &Service, contract: i32) -> String {
        let path = format!("/nebenkosten/schreiben/{}/tex", self.letter(s, contract));
        let page = s.browser.get(&path).await;
        assert_eq!(page.header("content-type"), "text/plain; charset=utf-8");
        page.html()
    }

    /// Sollmieten nach heute: „100.00 → 150.00“ steht als „2027-01 600.00 150.00“
    fn future_rents(&self, s: &Service, contract: i32) -> Vec<String> {
        s.db.list(&format!(
            "SELECT to_char(valid_from, 'YYYY-MM') || ' ' || round(base_rent, 2) || ' '
                    || round(prepayment, 2)
             FROM rent_check.amounts WHERE contract_id = {contract} AND valid_from > current_date
             ORDER BY valid_from"
        ))
    }
}

#[tokio::test]
async fn computes_a_year_to_the_cent() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let page = y.page(&s).await;
    assert_eq!(page.errors(), "");
    assert_eq!(page.stat("Kosten im Zeitraum"), "3.136,00 €");
    assert_eq!(page.stat("Auf Mieter verteilt"), "3.066,62 €");
    assert_eq!(page.stat("Leerstand (Vermieter)"), "69,38 €");
    assert_eq!(page.stat("Nachzahlungen"), "746,71 €");
    assert_eq!(page.stat("Guthaben"), "50,09 €");
    page.shows("01.01.2024 – 31.12.2024 (366 Tage)");

    let next = s.db.month(1).short_month();
    let rows = page.rows();
    let tenants: Vec<String> = rows[1..5].iter().map(|r| r.join("|")).collect();
    assert_eq!(
        tenants,
        [
            format!(
                "EG|Erika Muster|01.01.2024 – 31.12.2024 (366 Tage)|1.803,00 €|1.200,00 €|\
                 Nachzahlung 603,00 €|100,00 € → 150,00 € ab {next} Übernehmen|bereit"
            ),
            "OG|Paul Beispiel|01.01.2024 – 30.06.2024 (182 Tage) anteilig|669,91 €|720,00 €|\
             Guthaben 50,09 €||bereit"
                .to_owned(),
            "OG|Leerstand|01.07.2024 – 31.07.2024 (31 Tage) anteilig|69,38 €||||".to_owned(),
            format!(
                "OG|Emily Carter|01.08.2024 – 31.12.2024 (153 Tage) anteilig|593,71 €|450,00 €|\
                 Nachzahlung 143,71 €|90,00 € → 100,00 € ab {next} Übernehmen|bereit"
            ),
        ]
    );
    let details = s.browser.get(&y.at("/export?art=details")).await.csv();
    let shares: Vec<String> = details[1..]
        .iter()
        .map(|row| format!("{} {} {}", row[1], row[4], row[9]))
        .collect();
    assert_eq!(
        shares,
        [
            "Erika Muster Grundsteuer 600,00",
            "Erika Muster Müllabfuhr 183,00",
            "Erika Muster Wasser 320,00",
            "Erika Muster Heizkosten 700,00",
            "Paul Beispiel Grundsteuer 198,91",
            "Paul Beispiel Müllabfuhr 91,00",
            "Paul Beispiel Wasser 80,00",
            "Paul Beispiel Heizkosten 300,00",
            "Leerstand Grundsteuer 33,88",
            "Leerstand Müllabfuhr 15,50",
            "Leerstand Wasser 0,00",
            "Leerstand Heizkosten 20,00",
            "Emily Carter Grundsteuer 167,21",
            "Emily Carter Müllabfuhr 76,50",
            "Emily Carter Wasser 100,00",
            "Emily Carter Heizkosten 250,00",
        ]
    );
    let results = s.browser.get(&y.at("/export")).await.csv();
    assert_eq!(
        results[4][..8].join("|"),
        "OG|Emily Carter|2024-08-01|2024-12-31|153|593,71|450,00|-143,71"
    );
    let json = s.browser.get(&y.at("/export?format=json")).await.json();
    assert_eq!(json[0]["ergebnis"], -603.0);
    assert_eq!(json[0]["neu_ab"], s.db.month(1).iso());

    let start = s.get("/").await;
    assert_eq!(
        row(&start, "01.01.2024"),
        format!(
            "01.01.2024 – 31.12.2024 | {} | 0 von 3 erzeugt |  |  | abgelaufen 31.12.2025",
            s.db.day(0)
        )
    );
}

#[tokio::test]
async fn writes_all_letters_and_raises_the_prepayments() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let next = s.db.month(1);
    let nothing = s.browser.get(&y.at("/pdf")).await;
    s.browser
        .follow(&nothing)
        .await
        .ok()
        .shows("Es gibt noch kein erzeugtes Schreiben.");

    let form = y.page(&s).await.form(&y.at("/erzeugen"));
    let page = s.submit(&form).await;
    page.shows("3 Schreiben erzeugt.")
        .shows(&format!(
            "Die Vorauszahlung von 150,00 € ab {} steht in der Eingangskontrolle.",
            next.short_month()
        ))
        .shows("3 von 3 Schreiben erzeugt, 3 ohne Fehler");
    assert!(row(&page, "Erika").contains("eingetragen | erzeugt"));
    assert!(row(&page, "Paul").contains("50,09 € |  | erzeugt"));
    let month = next.iso_month();
    assert_eq!(
        y.future_rents(&s, y.house.erika),
        [format!("{month} 600.00 150.00")]
    );
    assert_eq!(
        y.future_rents(&s, y.house.emily),
        [format!("{month} 450.00 100.00")]
    );
    assert_eq!(y.future_rents(&s, y.house.paul), [""; 0]);
    assert_eq!(
        s.files("abrechnungen").len(),
        6,
        "je Schreiben .pdf und .tex"
    );

    let german = y.tex(&s, y.house.erika).await;
    for text in [
        "Erika Muster",
        "1.803,00",
        "603,00",
        "150,00",
        "12 × 100,00",
    ] {
        assert!(german.contains(text), "{text} fehlt in {german}");
    }
    let english = y.tex(&s, y.house.emily).await;
    for text in [
        "Emily Carter",
        "Dear Sir or Madam,",
        "143.71",
        "5 × ",
        "100.00",
    ] {
        assert!(english.contains(text), "{text} fehlt in {english}");
    }
    let pdf = s.browser.get(&y.at("/pdf")).await;
    assert_eq!(pdf.header("content-type"), "application/pdf");
    assert_eq!(
        pdf.header("content-disposition"),
        "inline; filename=\"2024-12-31_Betriebskosten_Musterhaus.pdf\""
    );
    let letter = format!("/nebenkosten/schreiben/{}/pdf", y.letter(&s, y.house.paul));
    let pdf = s.browser.get(&letter).await;
    assert!(pdf.header("content-disposition").starts_with("inline; "));
    let pdf = s.browser.get(&format!("{letter}?download=1")).await;
    assert!(
        pdf.header("content-disposition")
            .starts_with("attachment; ")
    );

    let start = row(&s.get("/").await, "01.01.2024");
    assert!(
        start.contains("alle 3 erzeugt | 746,71 € | 50,09 €"),
        "{start}"
    );
    // Alles steht schon drin
    let again = s.browser.post(&y.at("/hinterlegen"), &[]).await;
    s.browser
        .follow(&again)
        .await
        .ok()
        .shows("Keine neue Vorauszahlung zum Eintragen.");
}

/// Die Ansprache kommt vom Mietverhältnis und gilt für Anrede, Text und Mail, je Schreiben änderbar
#[tokio::test]
async fn addresses_tenants_personally() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    s.db.run(&format!(
        "INSERT INTO lease_contracts.leases (id, unit_id) OVERRIDING SYSTEM VALUE
             VALUES (1, {ground});
         INSERT INTO lease_contracts.tenants (id, salutation, first_name, last_name, email)
             OVERRIDING SYSTEM VALUE
             VALUES (1, 'Frau', 'Erika', 'Muster', 'erika@example.org');
         INSERT INTO lease_contracts.lease_tenants VALUES (1, 1, 1);
         UPDATE rent_check.contracts SET informal = true;
         UPDATE rent_check.contracts SET tenant = 'Paul und Pia Beispiel' WHERE id = {paul}",
        ground = h.ground,
        paul = h.paul,
    ));
    let position = s.position(h.property, "Steuer", "area", &[("kostenart", "1")]);
    let position = position.await;
    s.cost(h.property, position, "3.000,00", "01.01.2024", "31.12.2024")
        .await;
    let new = format!("/abrechnungen/neu?objekt={}", h.property);
    let mut form = s.get(&new).await.form("/nebenkosten/abrechnungen/neu");
    form.set("von", "01/2024").set("bis", "12/2024");
    s.submit(&form).await.shows("Abrechnung angelegt.");
    let y = Year {
        statement: s.db.get("SELECT max(id) FROM operating_costs.statements"),
        house: h,
        heating: 0,
    };
    let (erika, paul, emily) = (y.house.erika, y.house.paul, y.house.emily);
    for (tenant, tone, greeting) in [
        (erika, "du", "Hallo Erika,"),
        (paul, "ihr", "Hallo Paul und Pia Beispiel,"),
        (emily, "du", "Dear Emily Carter,"),
    ] {
        let form = y.letter_form(&s, tenant).await;
        assert_eq!(
            (form.get("ansprache"), form.get("anrede")),
            (tone, greeting)
        );
    }
    let mut form = y.letter_form(&s, paul).await;
    form.press("Speichern und PDF erzeugen");
    s.submit(&form).await;
    let tex = y.tex(&s, paul).await;
    for expected in [
        "anbei erhaltet ihr eure Betriebskostenabrechnung",
        "eurer Vorauszahlungen",
        "könnt ihr",
        "Euer Anteil",
        "Bitte teilt mir eure aktuelle Kontonummer mit",
    ] {
        assert!(tex.contains(expected), "{expected} fehlt in {tex}");
    }

    // Ein Wechsel im Formular passt erst nur die Anrede auf der Seite an
    let path = format!("/nebenkosten/schreiben/{}", y.letter(&s, erika));
    let mut form = y.letter_form(&s, erika).await;
    form.set("ansprache", "sie");
    let mut fields = form.clone();
    fields.fields.push(("aktion".into(), "vorschau".into()));
    let preview = s.submit(&fields).await.form(&path);
    assert_eq!(preview.get("anrede"), "Sehr geehrte Frau Muster,");
    assert_eq!(y.letter_form(&s, erika).await.get("ansprache"), "du");

    form.press("Speichern und PDF erzeugen");
    s.submit(&form).await;
    let tex = y.tex(&s, erika).await;
    assert!(tex.contains("Sehr geehrte Frau Muster,"));
    assert!(tex.contains("anbei erhalten Sie Ihre Betriebskostenabrechnung"));
    form.set("ansprache", "du");
    s.submit(&form).await;
    let tex = y.tex(&s, erika).await;
    assert!(tex.contains("Hallo Erika,") && tex.contains("anbei erhältst du deine"));
    let leftover = ["Ihre", "Ihnen", " Sie "];
    assert!(!leftover.iter().any(|word| tex.contains(word)), "{tex}");

    // Schreiben von vor der Ansprache sagen „Sie“ und gelten nicht als veraltet
    form.set("ansprache", "sie").set("anrede", "Guten Tag,");
    s.submit(&form).await;
    s.db.run(
        "UPDATE operating_costs.letters
         SET inputs = inputs - 'ansprache', context = context #- '{brief,ansprache}'",
    );
    let form = y.letter_form(&s, erika).await;
    assert_eq!(
        (form.get("ansprache"), form.get("anrede")),
        ("sie", "Guten Tag,")
    );
    let page = s.browser.get(&path).await.ok();
    page.hides("veraltet");
}

#[tokio::test]
async fn later_changes_make_a_letter_outdated() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    // Ein weiterer Beleg über 366 € nach Wohneinheiten ändert alle drei Schreiben
    let waste =
        s.db.get("SELECT id FROM operating_costs.positions WHERE name = 'Müllabfuhr'");
    s.cost(y.house.property, waste, "366", "01.01.2024", "31.12.2024")
        .await;
    let page = y.page(&s).await;
    for tenant in ["Erika", "Paul", "Emily"] {
        assert!(row(&page, tenant).contains("veraltet"), "{tenant}");
    }
    let path = format!("/schreiben/{}", y.letter(&s, y.house.erika));
    s.get(&path)
        .await
        .shows("Seit dem Erzeugen hat sich etwas geändert. Bitte neu erzeugen.");
    let mut form = y.letter_form(&s, y.house.erika).await;
    form.press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    page.shows("Abrechnung für Erika Muster erzeugt.")
        .hides("veraltet")
        .shows("Nachzahlung 786,00 €");
    // 786 € / 12 = 65,50 €, abgerundet auf 5 €: die erste Erhöhung wird ersetzt, nicht addiert
    assert_eq!(
        y.future_rents(&s, y.house.erika),
        [format!("{} 600.00 165.00", s.db.month(1).iso_month())]
    );
    assert_eq!(s.files("abrechnungen").len(), 6, "alte Dateien sind weg");
}

#[tokio::test]
async fn a_letter_takes_own_amounts() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let direct = format!("direkt_{}", y.heating);

    // Falsche Eingaben bleiben stehen und verhindern nur das Erzeugen
    let mut form = y.letter_form(&s, y.house.erika).await;
    form.set(&direct, "siebenhundert")
        .set("vorauszahlungen", "1.2.3")
        .set("empfaenger", "  ")
        .check("anpassung", "betrag")
        .press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    let errors = page.errors();
    for expected in [
        "Nicht erzeugt.",
        "Heizkosten: ",
        "Vorauszahlungen: ",
        "Bitte die neue Vorauszahlung eintragen.",
        "Der Empfänger fehlt.",
    ] {
        assert!(errors.contains(expected), "{expected} fehlt in {errors}");
    }
    assert_eq!(s.files("abrechnungen"), [""; 0]);
    let mut form = y.letter_form(&s, y.house.erika).await;
    assert_eq!(form.get(&direct), "siebenhundert");
    form.set("neue_vorauszahlung", "-5")
        .press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    assert!(
        page.errors().contains("eue Vorauszahlung"),
        "{}",
        page.errors()
    );

    form.set(&direct, "");
    form.press("Nur speichern");
    let page = s.submit(&form).await;
    page.shows("Eingaben gespeichert.");
    assert!(page.errors().contains("Der Betrag für Heizkosten fehlt."));
    assert!(row(&y.page(&s).await, "Erika").contains("fehlt"));

    // Eigene Beträge: 1.803 − 1.150 = 653 € Nachzahlung
    form.set(
        "empfaenger",
        "Erika Muster\r\nMusterweg 1\r\n12345 Musterstadt",
    )
    .set("anrede", "Liebe Erika,")
    .set("zusatz", "Die Heizung wurde im Mai gewartet.")
    .set(&direct, "350*2")
    .set("vorauszahlungen", "1.150,00")
    .set("vorauszahlungen_text", "10 × 100,00 € + 150,00 €")
    .set("neue_vorauszahlung", "180")
    .set("neue_ab", "03/2031")
    .uncheck("hinterlegen");
    form.press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    assert_eq!(page.errors(), "");
    page.shows("Abrechnung für Erika Muster erzeugt.")
        .shows("Nachzahlung 653,00 €")
        .shows("1.150,00 € (von Hand)")
        .shows("180,00 € ab März 2031 (bisher 100,00 €)");
    let tex = y.tex(&s, y.house.erika).await;
    for text in [
        "Liebe Erika,",
        "Die Heizung wurde im Mai gewartet.",
        "10 × 100,00",
        "653,00",
        "180,00",
    ] {
        assert!(tex.contains(text), "{text} fehlt in {tex}");
    }
    assert_eq!(y.future_rents(&s, y.house.erika), [""; 0], "abgewählt");

    // Nachträglich eintragen
    let record = format!(
        "/nebenkosten/schreiben/{}/hinterlegen",
        y.letter(&s, y.house.erika)
    );
    let page = s.submit(&page.form(&record)).await;
    page.shows("Die Vorauszahlung von 180,00 € ab 03/2031 steht in der Eingangskontrolle.")
        .shows("eingetragen");
    assert_eq!(y.future_rents(&s, y.house.erika), ["2031-03 600.00 180.00"]);

    // Keine Anpassung
    let mut form = y.letter_form(&s, y.house.emily).await;
    form.check("anpassung", "nein")
        .press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    page.shows("Abrechnung für Emily Carter erzeugt.")
        .hides("Neue Vorauszahlung jetzt");
    let id = y.letter(&s, y.house.emily);
    let page = s
        .browser
        .post(&format!("/nebenkosten/schreiben/{id}/hinterlegen"), &[])
        .await
        .ok();
    assert_eq!(
        page.errors(),
        "Das erzeugte Schreiben enthält keine neue Vorauszahlung."
    );
}

#[tokio::test]
async fn later_steps_take_over_the_new_prepayment() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let erika = y.house.erika;
    // Staffelmiete mit alter Vorauszahlung, danach eine schon vereinbarte andere
    s.db.rent(erika, &s.db.month(6).iso(), "620", "100");
    s.db.rent(erika, &s.db.month(18).iso(), "640", "175");
    let letter = y.letter(&s, erika).to_string();
    let answer = s
        .browser
        .post(&y.at("/hinterlegen"), &[("schreiben", &letter)])
        .await;
    s.browser.follow(&answer).await.ok().shows(&format!(
        "Erika Muster: Die Vorauszahlung von 150,00 € ab {} steht in der Eingangskontrolle, \
         auch in 1 späteren Sollmiete(n).",
        s.db.month(1).short_month()
    ));
    let month = |offset| s.db.month(offset).iso_month();
    assert_eq!(
        y.future_rents(&s, erika),
        [
            format!("{} 600.00 150.00", month(1)),
            format!("{} 620.00 150.00", month(6)),
            format!("{} 640.00 175.00", month(18)),
        ]
    );
    // Emily ist noch offen
    let page = y.page(&s).await;
    page.shows("Neue Vorauszahlung in Eingangskontrolle übernehmen");
    s.submit(&page.form(&y.at("/hinterlegen")))
        .await
        .shows("Emily Carter: Die Vorauszahlung von 100,00 €");
}

#[tokio::test]
async fn works_without_the_right_to_write_rents() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.db.run("REVOKE ALL ON ALL TABLES IN SCHEMA rent_check FROM rent_check_amounts_writer");
    let page = s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    page.shows("1 Schreiben erzeugt. Nicht erzeugt: ")
        .shows("Erika Muster: Die Eingangskontrolle nimmt noch keine Sollmieten von hier an");
    let mut form = y.letter_form(&s, y.house.erika).await;
    form.uncheck("hinterlegen")
        .press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    page.shows("Abrechnung für Erika Muster erzeugt.");
    let record = format!(
        "/nebenkosten/schreiben/{}/hinterlegen",
        y.letter(&s, y.house.erika)
    );
    let page = s.submit(&page.form(&record)).await;
    assert!(page.errors().contains("Rolle rent_check_amounts_writer"));
}

#[tokio::test]
async fn nothing_is_written_without_a_sender_or_a_working_builder() {
    let s = open_with(
        TestDb::new(),
        latex::failing_builder("! Missing $ inserted.").await,
    )
    .await;
    let y = year(&s).await;
    let page = s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    page.shows("0 Schreiben erzeugt. Nicht erzeugt: ")
        .shows("Missing $ inserted.");
    s.db.run("UPDATE rent_letters.sender SET name = ''");
    let page = y.page(&s).await;
    page.shows("Für den Briefkopf fehlt der Absender.");
    assert!(row(&page, "Erika").contains("Der Absender fehlt."));
    assert_eq!(y.future_rents(&s, y.house.erika), [""; 0]);
    assert_eq!(s.files("abrechnungen"), [""; 0]);
}

#[tokio::test]
async fn tenancies_can_differ_from_the_rent_check() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    let form = || async { y.page(&s).await.form(&y.at("/mietzeiten")) };

    for (contract, unit, tenant, from, to, message) in [
        ("", y.house.upper, "Gast", "", "", "Mietzeit von"),
        (
            "",
            y.house.upper,
            "Gast",
            "01.07.2024",
            "gestern",
            "Mietzeit bis",
        ),
        (
            "",
            y.house.upper,
            "Gast",
            "01.07.2024",
            "30.06.2024",
            "Die Mietzeit endet vor ihrem Anfang.",
        ),
        (
            "",
            y.house.upper,
            " ",
            "01.07.2024",
            "31.07.2024",
            "Bitte die Mieter eintragen.",
        ),
        (
            "",
            y.house.garage,
            "Gast",
            "01.07.2024",
            "31.07.2024",
            "Bitte die Einheit wählen.",
        ),
        (
            "99",
            y.house.upper,
            "",
            "01.07.2024",
            "",
            "Das Mietverhältnis gehört nicht zu den Einheiten der Abrechnung.",
        ),
    ] {
        let unit = unit.to_string();
        let fields = [
            ("vertrag", contract),
            ("einheit", &unit),
            ("mieter", tenant),
            ("von", from),
            ("bis", to),
        ];
        let answer = s.browser.post(&y.at("/mietzeiten"), &fields).await;
        s.browser.follow(&answer).await.ok().shows(message);
    }
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.tenancies"),
        0
    );

    // Paul zieht schon am 15. Juni aus: 167 statt 182 Tage
    let mut change = form().await;
    change
        .set("vertrag", &y.house.paul.to_string())
        .set("von", "01.01.2024")
        .set("bis", "15.06.2024");
    let page = s.submit(&change).await;
    page.shows("Mietzeit gespeichert.")
        .shows("Eingangskontrolle 01/2022 – 06/2024")
        .shows("Die Mietzeit beginnt oder endet nicht am Monatsrand.");
    let paul = row(&page, "Paul");
    assert!(
        paul.contains("01.01.2024 – 15.06.2024 (167 Tage) anteilig angepasst"),
        "{paul}"
    );

    // Im Juli wohnt jemand dort, den die Eingangskontrolle nicht kennt
    let mut guest = form().await;
    guest
        .set("einheit", &y.house.upper.to_string())
        .set("mieter", "Lena Sommer")
        .set("von", "01.07.2024")
        .set("bis", "31.07.2024")
        .set("sprache", "en");
    let page = s.submit(&guest).await;
    let lena = row(&page, "Lena");
    assert!(lena.contains("(31 Tage) anteilig nur hier"), "{lena}");
    let mut letters: Vec<i32> =
        s.db.list("SELECT id FROM operating_costs.letters WHERE contract_id < 0");
    let letter_id = letters.pop().unwrap();
    assert!(letters.is_empty());
    let path = format!("/schreiben/{letter_id}");
    let page = s.get(&path).await;
    let known = |link: &String| link.starts_with("/eingang/vertraege/");
    assert!(!page.links().iter().any(known), "dort gibt es sie nicht");
    let mut form = page.form(&format!("/nebenkosten{path}"));
    assert_eq!(form.get("anrede"), "Dear Sir or Madam,");
    form.set(&format!("direkt_{}", y.heating), "20")
        .set("vorauszahlungen", "90")
        .press("Speichern und PDF erzeugen");
    s.submit(&form)
        .await
        .shows("Abrechnung für Lena Sommer erzeugt.");

    // Entfernen: das Schreiben und seine Dateien verschwinden mit
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.tenancies");
    let remove = format!("/nebenkosten/mietzeiten/{id}/loeschen");
    let page = s.submit(&y.page(&s).await.form(&remove)).await;
    page.shows("Mietzeit entfernt").hides("Lena Sommer");
    assert_eq!(s.files("abrechnungen"), [""; 0]);
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.tenancies");
    let remove = format!("/nebenkosten/mietzeiten/{id}/loeschen");
    let page = s.submit(&y.page(&s).await.form(&remove)).await;
    assert!(row(&page, "Paul").contains("(182 Tage)"));
}

#[tokio::test]
async fn checks_the_settings_of_a_statement() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let new = "/nebenkosten/abrechnungen/neu";

    // Erst das Objekt wählen
    let mut form = s.browser.get(new).await.ok().form(new);
    form.set("objekt", &h.property.to_string()).press("Weiter");
    let form = s.submit(&form).await.form(new);
    assert_eq!(form.get("schwelle"), "120,00");
    assert_eq!(form.get("rundung"), "5,00");
    let today = s.db.day(0);
    assert_eq!(form.get("datum"), today.to_string());
    let last_year =
        s.db.get::<String>("SELECT to_char(current_date - interval '1 year', 'YYYY')");
    assert_eq!(form.get("von"), format!("01/{last_year}"));
    assert_eq!(form.get("bis"), format!("12/{last_year}"));

    for (field, value, message) in [
        ("von", "", "Bitte den ersten Monat des Zeitraums angeben."),
        (
            "bis",
            "Ende",
            "Bitte den letzten Monat des Zeitraums angeben.",
        ),
        ("bis", "12/2010", "Der Zeitraum endet vor seinem Anfang."),
        (
            "von",
            "01/2010",
            "Der Zeitraum darf höchstens zwölf Monate lang sein (§ 556 Abs. 3 BGB).",
        ),
        ("datum", "heute", "Datum der Schreiben"),
        (
            "datum",
            "01.07.2010",
            "Die Schreiben können erst nach dem Ende des Zeitraums datiert sein.",
        ),
        ("schwelle", "viel", "Schwelle: "),
        ("rundung", "-1", "Rundung: "),
    ] {
        let mut wrong = form.clone();
        wrong.set(field, value);
        let page = s.submit(&wrong).await;
        assert!(
            page.errors().contains(message),
            "{field}={value}: {}",
            page.errors()
        );
        assert_eq!(page.form(new).get(field), value, "Eingaben bleiben stehen");
    }
    let mut wrong = form.clone();
    wrong.uncheck("einheit");
    let page = s.submit(&wrong).await;
    assert_eq!(page.errors(), "Bitte mindestens eine Einheit wählen.");
    let page = s.browser.post(new, &[("von", "01/2024")]).await.ok();
    assert!(page.errors().contains("Bitte das Objekt wählen."));
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.statements"),
        0
    );

    // Zweimal derselbe Anfang geht nicht, die nächste schließt an und übernimmt die Texte
    let mut first = form.clone();
    first
        .set("von", "01/2024")
        .set("bis", "12/2024")
        .set("text_guthaben", "Das Guthaben überweisen wir.")
        .set("hinweis", "Nur dieses Jahr.")
        .check("einzelbelege", "ja");
    s.submit(&first).await.shows("Abrechnung angelegt.");
    let page = s.submit(&first).await;
    let twice = "Für das Objekt gibt es schon eine Abrechnung, die in diesem Monat beginnt.";
    assert_eq!(page.errors(), twice);
    let next = format!("{new}?objekt={}", h.property);
    let mut second = s.browser.get(&next).await.ok().form(new);
    assert_eq!(
        ["von", "bis", "text_guthaben", "hinweis", "einzelbelege"].map(|f| second.get(f)),
        [
            "01/2025",
            "12/2025",
            "Das Guthaben überweisen wir.",
            "",
            "ja"
        ]
    );
    s.submit(&second).await.shows("Abrechnung angelegt.");

    // Einstellungen ändern: ohne das Obergeschoss bleibt ein Schreiben
    let settings = "/abrechnungen/1/einstellungen";
    let mut form = s
        .get(settings)
        .await
        .form(&format!("/nebenkosten{settings}"));
    assert_eq!(form.get("hinweis"), "Nur dieses Jahr.");
    form.uncheck("einheit")
        .check("einheit", &h.ground.to_string());
    s.submit(&form).await.shows(
        "Einstellungen gespeichert. Schon erzeugte Schreiben bitte neu erzeugen. \
         2 Schreiben an Mietverhältnisse außerhalb des Zeitraums entfernt.",
    );
    let id: i32 = s.db.get("SELECT max(id) FROM operating_costs.statements");
    let settings = format!("/abrechnungen/{id}/einstellungen");
    second = s
        .get(&settings)
        .await
        .form(&format!("/nebenkosten{settings}"));
    second.set("von", "01/2024").set("bis", "06/2024");
    assert_eq!(s.submit(&second).await.errors(), twice);
    second.set("von", "").set("bis", "");
    assert!(s.submit(&second).await.errors().contains("ersten Monat"));
}

#[tokio::test]
async fn deletes_a_statement_with_its_files() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    let settings = y.at("/einstellungen");
    let mut form = s.browser.get(&settings).await.ok().form(&y.at("/loeschen"));
    let page = s.submit(&form).await;
    assert_eq!(
        page.errors(),
        "Zum Löschen bitte „Mit allen Schreiben löschen“ ankreuzen."
    );
    form.check("bestaetigt", "ja");
    s.submit(&form)
        .await
        .shows("Abrechnung 01.01.2024 – 31.12.2024 gelöscht.");
    assert_eq!(s.files("abrechnungen"), [""; 0]);
    assert_eq!(
        s.db.get::<i64>("SELECT count(*) FROM operating_costs.letters"),
        0
    );
    let gone = s.browser.get(&y.at("")).await;
    assert_eq!(gone.status, 404);
}

#[tokio::test]
async fn sends_a_statement_by_mail() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.db.run(&format!(
        "WITH t AS (INSERT INTO lease_contracts.tenants (salutation, first_name, last_name, email)
                    VALUES ('Frau', 'Erika', 'Muster', 'erika@example.org') RETURNING id),
              l AS (INSERT INTO lease_contracts.leases (unit_id, contract_id) VALUES ({}, {})
                    RETURNING id)
         INSERT INTO lease_contracts.lease_tenants (lease_id, tenant_id, position)
         SELECT l.id, t.id, 1 FROM l, t",
        y.house.ground, y.house.erika
    ));
    let id = y.letter(&s, y.house.erika);
    let path = format!("/schreiben/{id}");
    let send = format!("/nebenkosten{path}/mail");
    let page = s.browser.post(&send, &[]).await.ok();
    page.shows("Das PDF fehlt. Erst „Erzeugen“, dann senden.");
    assert_eq!(s.db.get::<i64>("SELECT count(*) FROM mail.messages"), 0);

    let mut form = y.letter_form(&s, y.house.erika).await;
    form.press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    page.shows(crate::mail::NOT_CONFIGURED);
    s.db.run("UPDATE mail.status SET configured = true");
    // Erst nur ein Entwurf, weiter geht es im Postfach
    let submit = s.get(&path).await.form(&send);
    assert_eq!(
        s.browser.submit(&submit).await.redirect(),
        "/mail/pruefen/1"
    );
    let draft: Vec<String> = s.db.list(
        "SELECT unnest(ARRAY[service || ' ' || reference || ' ' || status, origin, to_address,
                             subject, body])
         FROM mail.messages",
    );
    assert_eq!(
        draft[..4],
        [
            format!("operating_costs letter:{id} draft"),
            format!("/nebenkosten{path}"),
            "Erika Muster <erika@example.org>".to_owned(),
            "Betriebskostenabrechnung 01.01.2024 – 31.12.2024".to_owned(),
        ]
    );
    assert!(draft[4].contains("(EG, Musterhaus) als PDF."));
    let page = s.get(&path).await;
    page.shows("ist noch nicht verschickt")
        .hides("Mail ansehen und senden …");
    assert_eq!(page.link("/mail/pruefen/"), "/mail/pruefen/1");
    assert!(row(&y.page(&s).await, "Erika").contains("Entwurf, nicht verschickt"));

    // Neu erzeugt: Der Entwurf mit dem alten PDF entfällt
    s.submit(&form).await;
    let states = || -> Vec<String> { s.db.list("SELECT status FROM mail.messages ORDER BY id") };
    assert_eq!(states(), ["cancelled"]);
    s.browser.submit(&submit).await.redirect();
    s.db.run("DELETE FROM mail.messages WHERE status = 'cancelled'");
    s.db.send_mails();
    s.db.run("UPDATE mail.messages SET status = 'queued', sent_at = NULL");
    s.get(&path).await.shows("wartet").shows("im Postausgang");
    assert!(row(&y.page(&s).await, "Erika").contains("Mail wartet"));
    s.db.run("UPDATE mail.messages SET status = 'failed', error = '550 unbekannt', attempts = 5");
    s.browser
        .part(&format!("/nebenkosten{path}/versand"))
        .await
        .ok()
        .shows("550 unbekannt");
    assert!(row(&y.page(&s).await, "Erika").contains("Mail fehlgeschlagen"));
    s.db.run("UPDATE mail.messages SET status = 'sent', sent_at = now()");
    let today = s.db.day(0);
    let sent = format!("per Mail verschickt am {today} an erika@example.org");
    s.get(&path).await.shows(&sent);
    assert!(row(&y.page(&s).await, "Erika").contains(&format!("per Mail {today}")));

    // Paul hat keinen Mietvertrag, vorgeschlagen ist die Adresse des letzten Schreibens
    s.db.run(&format!(
        "INSERT INTO rent_letters.letters
             (contract_id, kind, tenant, letter_date, effective_month, old_base, new_base,
              prepayment, inputs, file, mailed_at, mailed_to)
         VALUES ({}, 'index', 'Paul Beispiel', current_date, date_trunc('month', current_date),
                 0, 0, 0, '{{}}', '', now(), 'paul@example.org, p.beispiel@example.org')",
        y.house.paul
    ));
    let mut form = y.letter_form(&s, y.house.paul).await;
    form.press("Speichern und PDF erzeugen");
    let page = s.submit(&form).await;
    let send = format!("/nebenkosten/schreiben/{}/mail", y.letter(&s, y.house.paul));
    s.browser.submit(&page.form(&send)).await.redirect();
    assert_eq!(
        s.db.get::<String>("SELECT to_address FROM mail.messages WHERE status = 'draft'"),
        "paul@example.org, p.beispiel@example.org"
    );

    let file: String = s.db.get(&format!(
        "SELECT file FROM operating_costs.letters WHERE contract_id = {}",
        y.house.paul
    ));
    std::fs::remove_file(s.dir.path().join(format!("{file}.pdf"))).unwrap();
    let page = s.browser.post(&send, &[]).await.ok();
    page.shows("Das PDF fehlt. Erst „Erzeugen“, dann senden.");

    // Ohne die Rolle bleibt der letzte Stand stehen
    s.db.lock("mail");
    let page = s.get(&path).await;
    page.shows(crate::mail::NO_MAIL).shows(&sent);
    let page = s.browser.post(&send, &[]).await.ok();
    page.shows(crate::mail::NO_MAIL);
}

/// § 556 Abs. 3 BGB: erinnert, bis alle Schreiben verschickt sind
#[tokio::test]
async fn announces_the_deadline() {
    let s = open(TestDb::new()).await;
    let h = house(&s.db);
    let year = s.db.day(0).year;
    let shown = async || {
        due::refresh(s.state.clone()).await.unwrap();
        s.db.list::<String>(
            "SELECT concat_ws('|', ref_id, occasion, due_date, title, note, links #>> '{0,href}')
             FROM operating_costs.due ORDER BY occasion",
        )
    };
    // Noch keine Abrechnung: nur der letzte abgelaufene Zeitraum, nicht alle davor
    let rows = shown().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let start = format!(
        "{}|{}-12-31|{year}-12-31|Nebenkostenabrechnung {}, Musterhaus|Für den Zeitraum gibt es \
         noch keine Abrechnung.",
        h.property,
        year - 1,
        year - 1
    );
    assert!(rows[0].starts_with(&start), "{rows:?}");
    assert!(rows[0].ends_with(&format!("abrechnungen/neu?objekt={}", h.property)));

    // Den Zeitraum, der beim Verkauf läuft, rechnet der Käufer ab, die davor bleiben
    let sell = |day: &str| {
        s.db.run(&format!("UPDATE properties.properties SET sold_on = {day}"));
    };
    sell("date_trunc('year', current_date)::date");
    assert_eq!(shown().await, rows);
    sell(&format!("'{}-07-01'", year - 1));
    assert_eq!(shown().await.len(), 0);
    sell("NULL");

    let new = format!("/abrechnungen/neu?objekt={}", h.property);
    let form = s.get(&new).await.form("/nebenkosten/abrechnungen/neu");
    s.submit(&form).await.shows("Abrechnung angelegt.");
    sell("current_date");
    s.get(&new).await.shows("rechnet der Käufer ab");
    sell("NULL");
    let page = "/abrechnungen/1";
    s.get(page).await.hides("als verschickt vermerken");
    assert!(shown().await[0].contains("0 von 2 Schreiben verschickt, 0 erzeugt."));
    s.db.run("UPDATE operating_costs.letters SET generated_at = now()");
    let action = "/nebenkosten/abrechnungen/1/verschickt";
    let mut form = s.get(page).await.form(action);
    form.set("datum", &s.db.day(1).iso());
    s.submit(&form).await.shows("bitte ein Datum bis heute");
    form.set("datum", &s.db.day(0).iso());
    let after = s.submit(&form).await;
    after
        .shows("2 Schreiben als verschickt am")
        .hides("Schreiben als verschickt vermerken");
    assert!(shown().await.is_empty());

    // Rückgängig am Schreiben, dann eine unzustellbare Mail
    let letter = "/nebenkosten/schreiben/1/verschickt";
    let form = s.get("/schreiben/1").await.form(letter);
    let page = s.submit(&form).await;
    page.shows("gilt nicht mehr als verschickt");
    assert!(shown().await[0].contains("1 von 2 Schreiben verschickt"));
    s.db.run("UPDATE operating_costs.letters SET mail_returned_at = now() WHERE id = 1");
    let rows = shown().await;
    assert!(rows[0].contains(&format!("|{}-12-31/{}|", year - 1, s.db.day(0).iso())));
    assert!(rows[0].contains("als unzustellbar zurück"), "{rows:?}");
    s.submit(&page.form(letter)).await.shows("vermerkt.");
    assert!(shown().await.is_empty());

    // Eine verstrichene Frist bleibt stehen, wenn sie bekannt war
    s.db.run(&format!(
        "DELETE FROM operating_costs.statements;
         INSERT INTO operating_costs.due (kind, ref_id, occasion, title)
         VALUES ('statement', {}, '{}-12-31', '')",
        h.property,
        year - 2
    ));
    assert_eq!(shown().await.len(), 2);
    // Ohne Vorauszahlungen gibt es nichts abzurechnen
    s.db.run("UPDATE rent_check.amounts SET prepayment = 0");
    assert!(shown().await.is_empty());
    s.db.lock("rent_check");
    due::refresh(s.state.clone()).await.unwrap();
}

#[tokio::test]
async fn pdflatex_sets_the_letters() {
    let s = open_with(TestDb::new(), latex::real_builder().await).await;
    let y = year(&s).await;
    let settings = y.at("/einstellungen");
    let mut form = s.browser.get(&settings).await.ok().form(&settings);
    form.check("einzelbelege", "ja")
        .set("hinweis", "Sonderzeichen: 50 % & „Anführung“ – § 2 BetrKV_");
    s.submit(&form).await;
    let page = s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    page.shows("3 Schreiben erzeugt.").hides("Nicht erzeugt");
    let pdf = s.browser.get(&y.at("/pdf")).await;
    assert_eq!(pdf.header("content-type"), "application/pdf");
}
