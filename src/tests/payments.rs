//! Zahlungen zu verschickten Abrechnungen: aus den Umsätzen, mit der Miete oder von Hand

use super::{Service, open, row, statements::year};
use crate::due;
use common::testing::TestDb;

/// Aufgaben zu Zahlungen
async fn tasks(s: &Service) -> Vec<String> {
    due::refresh(s.state.clone()).await.unwrap();
    s.db.list(
        "SELECT concat_ws('|', title, due_date - current_date, note) FROM operating_costs.due
         WHERE kind = 'payment' ORDER BY ref_id",
    )
}

#[tokio::test]
async fn follows_the_payments() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.submit(&y.page(&s).await.form(&y.at("/erzeugen")))
        .await
        .shows("3 Schreiben erzeugt.")
        .hides("noch nicht gezahlt");
    assert!(tasks(&s).await.is_empty(), "noch nicht verschickt");
    s.db.run("UPDATE operating_costs.letters SET posted_on = current_date");
    let page = y.page(&s).await;
    page.shows("3 noch nicht bezahlt");
    // Erika und Emily zahlen nach, Paul bekommt etwas zurück
    let amounts: Vec<String> = s.db.list(
        "SELECT concat_ws(' ', split_part(tenant, ' ', 1), balance)
         FROM operating_costs.letters ORDER BY contract_id",
    );
    assert_eq!(amounts, ["Erika -603.00", "Paul 50.09", "Emily -143.71"]);
    assert!(row(&page, "EG").contains("noch nicht gezahlt"));
    let rows = tasks(&s).await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(
        rows[0].starts_with("Nachzahlung prüfen: Erika Muster, Musterhaus|30|603,00"),
        "{rows:?}"
    );
    assert!(rows[1].starts_with("Guthaben auszahlen: Paul Beispiel"));
    s.get("/").await.shows("offen 746,71").shows("offen 50,09");

    // Erika zahlt in zwei Raten in der Kategorie der Abrechnungen, Emily mit der Miete
    let settlement = s.db.category("Abrechnung", "Musterhaus", "operating_cost");
    s.db.run(&format!(
        "UPDATE rules.categories SET cost_type = 18 WHERE id = {settlement}"
    ));
    let today = s.db.day(0).iso();
    let pay = |amount: &str, party: &str, category: i32| {
        let booking = s.db.booking(&today, amount, party, "Nebenkosten 2024");
        s.db.categorize(booking, category);
    };
    pay("400", "Erika Muster", settlement);
    let rent =
        s.db.get("SELECT id FROM rules.categories WHERE name = 'Miete OG'");
    pay("683.71", "Emily Carter", rent);
    let page = y.page(&s).await;
    page.shows("noch 203,00\u{a0}€ offen")
        .shows("2 noch nicht bezahlt")
        .shows("gezahlt ");
    let rows = tasks(&s).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].contains("Noch 203,00\u{a0}€ von 603,00\u{a0}€"));
    let emily = format!("/schreiben/{}", y.letter(&s, y.house.emily));
    s.get(&emily).await.shows("Emily Carter, mit der Miete");

    // Der Rest bar, das Guthaben mit der Miete verrechnet
    let letter = format!("/schreiben/{}", y.letter(&s, y.house.erika));
    let action = format!("{letter}/zahlung");
    let form = s.get(&letter).await.form(&format!("/nebenkosten{action}"));
    assert_eq!((form.get("betrag"), form.get("wie")), ("203,00", "bar"));
    for (field, value, message) in [
        ("betrag", "0", "Bitte den Betrag eintragen."),
        ("datum", &s.db.day(1).iso(), "bitte ein Datum bis heute"),
        ("datum", "", "Erledigt am fehlt."),
    ] {
        let mut wrong = form.clone();
        wrong.set(field, value);
        s.submit(&wrong).await.shows(message);
    }
    s.submit(&form)
        .await
        .shows("als erledigt vermerkt.")
        .shows("bar gezahlt")
        .shows("Vermerk entfernen");
    let refund = format!("/schreiben/{}", y.letter(&s, y.house.paul));
    s.save(&refund, &format!("{refund}/zahlung"), &[("wie", "miete")])
        .await
        .shows("mit der Miete verrechnet");
    assert!(tasks(&s).await.is_empty());
    let overview = s.get("/").await;
    let row = overview.row("01.01.2024");
    assert!(!row.join(" ").contains("offen"), "{row:?}");

    // Ohne Vermerk ist der Rest wieder offen
    let mut form = s.get(&letter).await.form(&format!("/nebenkosten{action}"));
    form.press("Vermerk entfernen");
    s.submit(&form).await.shows("Vermerk entfernt.");
    assert_eq!(tasks(&s).await.len(), 1);
    // Eine alte Abrechnung behält ihre Aufgabe, bekommt aber keine neue
    s.db.run("UPDATE operating_costs.letters SET posted_on = current_date - 400");
    assert_eq!(tasks(&s).await.len(), 1);
    s.db.run("DELETE FROM operating_costs.due");
    assert!(tasks(&s).await.is_empty());
}

#[tokio::test]
async fn works_without_the_bookings() {
    let s = open(TestDb::new()).await;
    let y = year(&s).await;
    s.submit(&y.page(&s).await.form(&y.at("/erzeugen"))).await;
    s.db.run("UPDATE operating_costs.letters SET posted_on = current_date");
    s.db.lock("categorization");
    y.page(&s).await.shows("noch nicht gezahlt");
    due::refresh(s.state.clone()).await.unwrap();
}
