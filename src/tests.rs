//! Einrichtung, Belege, Bescheide, Abrechnungen und Schreiben gegen eine echte Datenbank. Das PDF
//! liefert meist ein Ersatz; wo es auf den Satz ankommt, baut es pdflatex.

mod bundle;
mod costs;
mod notices;
mod payments;
mod setup;
mod statements;
mod tax_co2;

use common::{
    config::LetterConfig,
    testing::{Browser, Form, Page, TempDir, TestDb, latex},
};

use crate::{MIGRATIONS, pages, web};

const START: &str = "/nebenkosten/";

struct Service {
    browser: Browser,
    state: web::Shared,
    db: TestDb,
    dir: TempDir,
}

async fn open(db: TestDb) -> Service {
    open_with(db, latex::builder().await).await
}

async fn open_with(db: TestDb, builder_url: String) -> Service {
    let dir = TempDir::new();
    let config = LetterConfig {
        base: db.config("operating-costs"),
        data_dir: dir.path(),
        builder_url,
    };
    let state = web::AppState::new(&config).unwrap();
    state.files.prepare().await.unwrap();
    let app = web::app(&web::UI, pages::router(state.clone()), state.clone());
    Service {
        browser: Browser::new(app),
        state,
        db,
        dir,
    }
}

fn values(form: &Form, name: &str) -> Vec<String> {
    let fields = form.fields.iter().filter(|(key, _)| key == name);
    fields.map(|(_, value)| value.clone()).collect()
}

/// Zellen der ersten Zeile mit diesem Text als ein Text
fn row(page: &Page, text: &str) -> String {
    page.row(text).join(" | ")
}

impl Service {
    async fn get(&self, path: &str) -> Page {
        self.browser.get(&format!("/nebenkosten{path}")).await.ok()
    }

    /// Schickt das Formular ab und öffnet die Seite danach
    async fn submit(&self, form: &Form) -> Page {
        let answer = self.browser.submit(form).await;
        if answer.status.is_redirection() {
            self.browser.follow(&answer).await.ok()
        } else {
            answer.ok()
        }
    }

    /// Füllt auf der Seite das Formular nach `action` aus und schickt es ab
    async fn save(&self, page: &str, action: &str, fields: &[(&str, &str)]) -> Page {
        let mut form = self.get(page).await.form(&format!("/nebenkosten{action}"));
        for (name, value) in fields {
            form.set(name, value);
        }
        self.submit(&form).await
    }

    async fn position(&self, property: i32, name: &str, key: &str, more: &[(&str, &str)]) -> i32 {
        let page = format!("/objekte/{property}");
        let fields = [&[("name", name), ("schluessel", key)], more].concat();
        self.save(&page, &format!("{page}/positionen"), &fields)
            .await
            .shows(&format!("Kostenposition {name} angelegt."));
        self.db.get(&format!(
            "SELECT id FROM operating_costs.positions
             WHERE property_id = {property} AND name = '{name}'"
        ))
    }

    async fn meter(&self, property: i32, unit: &str, kind: &str, name: &str) -> i32 {
        let page = format!("/objekte/{property}");
        let fields = [("einheit", unit), ("art", kind), ("name", name)];
        self.save(&page, &format!("{page}/zaehler"), &fields)
            .await
            .shows("Zähler angelegt.");
        self.db.get("SELECT max(id) FROM operating_costs.meters")
    }

    /// Trägt die Stände eines Stichtags ein
    async fn read(&self, property: i32, date: &str, readings: &[(i32, &str)]) -> Page {
        let page = format!("/objekte/{property}/ablesungen");
        let names: Vec<String> = readings.iter().map(|(id, _)| format!("z{id}")).collect();
        let mut fields = vec![("datum", date)];
        fields.extend(
            names
                .iter()
                .zip(readings)
                .map(|(n, (_, v))| (n.as_str(), *v)),
        );
        self.save(&page, &page, &fields).await
    }

    /// Erfasst einen Beleg von Hand
    async fn cost(&self, property: i32, position: i32, amount: &str, from: &str, to: &str) -> i32 {
        let page = format!("/objekte/{property}/kosten/neu");
        let fields = [
            ("position", position.to_string()),
            ("betrag", amount.to_owned()),
            ("von", from.to_owned()),
            ("bis", to.to_owned()),
        ];
        let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (*n, v.as_str())).collect();
        self.save(&page, &page, &fields).await.shows("gespeichert.");
        self.db.get("SELECT max(id) FROM operating_costs.costs")
    }

    /// Dateien im Datenverzeichnis
    fn files(&self, folder: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut open = vec![self.dir.path().join(folder)];
        while let Some(path) = open.pop() {
            if path.is_dir() {
                open.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
            } else if path.exists() {
                found.push(path.file_name().unwrap().to_str().unwrap().to_owned());
            }
        }
        found.sort();
        found
    }
}

/// Haus mit zwei Wohnungen und einer Garage. Im Obergeschoss zieht Paul Beispiel Ende Juni 2024
/// aus und Emily Carter im August ein.
struct House {
    property: i32,
    ground: i32,
    upper: i32,
    garage: i32,
    erika: i32,
    paul: i32,
    emily: i32,
}

fn house(db: &TestDb) -> House {
    let property = db.property("Musterhaus");
    let ground = db.unit(property, "EG", "apartment", 60.0);
    let upper = db.unit(property, "OG", "apartment", 40.0);
    let garage = db.unit(property, "Garage", "parking", 0.0);
    let ground_rent = db.category("Miete EG", "Musterhaus", "rent");
    let upper_rent = db.category("Miete OG", "Musterhaus", "rent");
    let erika = db.contract(ground, ground_rent, "Erika Muster", "2022-01-01");
    let paul = db.contract(upper, upper_rent, "Paul Beispiel", "2022-01-01");
    let emily = db.contract(upper, upper_rent, "Emily Carter", "2024-08-01");
    db.rent(erika, "2022-01-01", "600", "100");
    db.rent(paul, "2022-01-01", "400", "120");
    db.rent(emily, "2024-08-01", "450", "90");
    db.run(&format!(
        "UPDATE rent_check.contracts SET end_month = '2024-06-01' WHERE id = {paul};
         UPDATE rent_check.contracts SET language = 'en' WHERE id = {emily};
         UPDATE rent_letters.sender SET name = 'Max Vermieter', street = 'Hauptstraße 3',
                postal_code = '12345', city = 'Musterstadt'"
    ));
    House {
        property,
        ground,
        upper,
        garage,
        erika,
        paul,
        emily,
    }
}

#[tokio::test]
async fn migrates() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations");
    TestDb::check_migrations("operating-costs", "operating_costs", MIGRATIONS, dir).await;
}

#[tokio::test]
async fn every_page_opens_and_every_link_leads_somewhere() {
    let s = open(TestDb::with_sample_data()).await;
    let pages = s.browser.crawl("/nebenkosten", &[START]).await;
    for expected in [
        "/nebenkosten/objekte/1",
        "/nebenkosten/objekte/1/kategorien",
        "/nebenkosten/positionen/1",
        "/nebenkosten/bescheide/1",
        "/nebenkosten/abrechnungen/1",
        "/nebenkosten/schreiben/1",
        "/nebenkosten/vorlagen",
    ] {
        assert!(
            pages.iter().any(|page| page == expected),
            "{expected} ist nicht verlinkt: {pages:#?}"
        );
    }
}
