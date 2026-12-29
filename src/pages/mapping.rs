//! Zuordnung der Umsatz-Kategorien aus category-rules zu den Kostenpositionen eines Objekts.
//! Eine Kategorie kann zu mehreren Positionen gehören und eine Position mehrere Kategorien
//! haben; ihre Umsätze werden unter Belege vorgeschlagen.

use std::collections::BTreeSet;

use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
};
use tokio_postgres::GenericClient;

use super::{BASE, Fields, NoticeQuery, redirect_with};
use crate::{
    model::{self, Category, PositionRow, Property},
    web::{PageResult, Shared, render},
};

pub struct Toggle {
    pub position_id: i32,
    pub name: String,
    pub checked: bool,
}

pub struct CategoryRow {
    pub id: i32,
    pub name: String,
    pub detail: String,
    pub toggles: Vec<Toggle>,
    pub linked: usize,
}

#[derive(Template)]
#[template(path = "mapping.html")]
struct MappingPage {
    nav: &'static str,
    notice: String,
    errors: Vec<String>,
    property: Property,
    /// Betriebskosten-Kategorien des Objekts und ohne Objekt, dazu verknüpfte, die es nicht
    /// mehr gibt
    main: Vec<CategoryRow>,
    /// Andere Zwecke und Betriebskosten anderer Objekte
    other: Vec<CategoryRow>,
    other_linked: usize,
    has_positions: bool,
    readable: bool,
}

fn row(category: &Category, positions: &[PositionRow], detail: String) -> CategoryRow {
    let toggles: Vec<Toggle> = positions
        .iter()
        .map(|p| Toggle {
            position_id: p.id,
            name: p.name.clone(),
            checked: p.category_ids.contains(&category.id),
        })
        .collect();
    CategoryRow {
        id: category.id,
        name: category.name.clone(),
        detail,
        linked: toggles.iter().filter(|t| t.checked).count(),
        toggles,
    }
}

fn detail(category: &Category, with_purpose: bool) -> String {
    let mut parts = Vec::new();
    if with_purpose {
        parts.push(category.purpose_name.clone());
    }
    if let Some(t) = category.cost_type {
        parts.push(model::cost_type_label(Some(t)));
    }
    if !category.property.is_empty() {
        parts.push(category.property.clone());
    }
    parts.join(" · ")
}

/// Teilt die Kategorien in die des Objekts und alle anderen. Verknüpfte Kategorien, die es
/// nicht mehr gibt (gelöscht oder Zweck geändert), stehen oben, damit man sie lösen kann.
fn rows(
    property: &Property,
    categories: &[Category],
    positions: &[PositionRow],
) -> (Vec<CategoryRow>, Vec<CategoryRow>) {
    let known: BTreeSet<i32> = categories.iter().map(|c| c.id).collect();
    let linked: BTreeSet<i32> = positions
        .iter()
        .flat_map(|p| p.category_ids.iter().copied())
        .collect();
    let mut main: Vec<CategoryRow> = linked
        .difference(&known)
        .map(|id| {
            let missing = Category {
                id: *id,
                name: format!("Kategorie {id}"),
                property: String::new(),
                cost_type: None,
                purpose: String::new(),
                purpose_name: String::new(),
            };
            row(
                &missing,
                positions,
                "nicht mehr vorhanden oder Mieteingang".into(),
            )
        })
        .collect();
    let mut other = Vec::new();
    for category in categories {
        if category.belongs_to(&property.name) {
            main.push(row(category, positions, detail(category, false)));
        } else {
            other.push(row(category, positions, detail(category, true)));
        }
    }
    (main, other)
}

async fn mapping_page(
    db: &impl GenericClient,
    property_id: i32,
    notice: String,
    errors: Vec<String>,
) -> PageResult {
    let property = model::property(db, property_id).await?;
    let positions = model::positions(db, property_id).await?;
    let categories = model::all_categories(db).await?;
    let readable = categories.is_some();
    let (main, other) = rows(
        &property,
        categories.as_deref().unwrap_or_default(),
        &positions,
    );
    render(&MappingPage {
        nav: "nebenkosten",
        notice,
        errors,
        other_linked: other.iter().filter(|r| r.linked > 0).count(),
        has_positions: !positions.is_empty(),
        readable,
        main,
        other,
        property,
    })
}

pub async fn page(
    State(state): State<Shared>,
    Path(id): Path<i32>,
    Query(query): Query<NoticeQuery>,
) -> PageResult {
    let db = state.db().await?;
    mapping_page(&**db, id, query.hinweis, Vec::new()).await
}

/// Paare (Position, Kategorie) aus dem Formular: k<Kategorie> = <Position>, einmal je
/// angekreuzter Position. Nur Positionen des Objekts und Kategorien, die auf der Seite standen.
fn parse(
    fields: &Fields,
    positions: &[PositionRow],
    allowed: &BTreeSet<i32>,
) -> Result<BTreeSet<(i32, i32)>, Vec<String>> {
    let mut pairs = BTreeSet::new();
    let mut errors = Vec::new();
    for (name, value) in fields {
        let Some(category) = name.strip_prefix('k') else {
            continue;
        };
        let category_id = category
            .parse::<i32>()
            .ok()
            .filter(|id| allowed.contains(id));
        let position_id = value
            .parse::<i32>()
            .ok()
            .filter(|id| positions.iter().any(|p| p.id == *id));
        match (category_id, position_id) {
            (Some(c), Some(p)) => {
                pairs.insert((p, c));
            }
            _ => errors.push(format!(
                "Die Zuordnung {name} = {value} passt nicht zu diesem Objekt."
            )),
        }
    }
    if errors.is_empty() {
        Ok(pairs)
    } else {
        Err(errors)
    }
}

pub async fn save(
    State(state): State<Shared>,
    Path(property_id): Path<i32>,
    Form(fields): Form<Fields>,
) -> PageResult {
    let mut db = state.db().await?;
    let property = model::property(&**db, property_id).await?;
    let positions = model::positions(&**db, property_id).await?;
    let Some(categories) = model::all_categories(&**db).await? else {
        return mapping_page(
            &**db,
            property_id,
            String::new(),
            vec!["Die Kategorien sind nicht lesbar, es wurde nichts geändert.".into()],
        )
        .await;
    };
    let (main, other) = rows(&property, &categories, &positions);
    let allowed: BTreeSet<i32> = main.iter().chain(&other).map(|r| r.id).collect();
    let pairs = match parse(&fields, &positions, &allowed) {
        Ok(pairs) => pairs,
        Err(errors) => return mapping_page(&**db, property_id, String::new(), errors).await,
    };
    let tx = db.transaction().await?;
    tx.execute(
        "DELETE FROM operating_costs.position_categories pc
         USING operating_costs.positions p
         WHERE p.id = pc.position_id AND p.property_id = $1",
        &[&property_id],
    )
    .await?;
    let (position_ids, category_ids): (Vec<i32>, Vec<i32>) = pairs.iter().copied().unzip();
    tx.execute(
        "INSERT INTO operating_costs.position_categories (position_id, category_id)
         SELECT * FROM unnest($1::integer[], $2::integer[])",
        &[&position_ids, &category_ids],
    )
    .await?;
    tx.commit().await?;
    let linked: BTreeSet<i32> = category_ids.iter().copied().collect();
    Ok(redirect_with(
        &format!("{BASE}/objekte/{property_id}/kategorien"),
        &format!(
            "Gespeichert: {} Kategorien mit Kostenpositionen verknüpft.",
            linked.len()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calc::Key;

    fn position(id: i32, category_ids: Vec<i32>) -> PositionRow {
        PositionRow {
            id,
            name: format!("Position {id}"),
            key: Key::Area,
            meter_kind: String::new(),
            meter_unit: "m³".into(),
            cost_type: None,
            category_ids,
            sort: 100,
            note: String::new(),
            billing: crate::period::Billing::Yearly,
            parent_id: None,
            labor_kind: None,
            labor_percent: None,
        }
    }

    fn category(id: i32, purpose: &str, property: &str) -> Category {
        Category {
            id,
            name: format!("Kategorie {id}"),
            property: property.into(),
            cost_type: None,
            purpose: purpose.into(),
            purpose_name: purpose.into(),
        }
    }

    fn property(name: &str) -> Property {
        Property {
            id: 1,
            name: name.into(),
            street: String::new(),
            postal_code: String::new(),
            city: String::new(),
            billing_start: 1,
            billing_months: 12,
            sold_on: None,
        }
    }

    #[test]
    fn reads_several_positions_per_category() {
        let positions = [position(1, vec![]), position(2, vec![])];
        let allowed = BTreeSet::from([10, 11]);
        let fields = vec![
            ("k10".to_owned(), "1".to_owned()),
            ("k10".to_owned(), "2".to_owned()),
            ("k11".to_owned(), "2".to_owned()),
            ("andere".to_owned(), "x".to_owned()),
        ];
        assert_eq!(
            parse(&fields, &positions, &allowed).unwrap(),
            BTreeSet::from([(1, 10), (2, 10), (2, 11)])
        );
    }

    #[test]
    fn rejects_foreign_positions_and_categories() {
        let positions = [position(1, vec![])];
        let allowed = BTreeSet::from([10]);
        let fields = vec![("k10".to_owned(), "7".to_owned())];
        assert!(parse(&fields, &positions, &allowed).is_err());
        let fields = vec![("k99".to_owned(), "1".to_owned())];
        assert!(parse(&fields, &positions, &allowed).is_err());
    }

    #[test]
    fn splits_categories_by_property_and_keeps_missing_links() {
        let positions = [position(1, vec![10, 12, 99])];
        let categories = [
            category(10, "operating_cost", ""),
            category(11, "operating_cost", "Musterstr. 1"),
            category(12, "maintenance", ""),
            category(13, "operating_cost", "Anderes Haus"),
        ];
        let (main, other) = rows(&property("musterstr. 1"), &categories, &positions);
        let ids = |rows: &[CategoryRow]| rows.iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(&main), vec![99, 10, 11]);
        assert_eq!(ids(&other), vec![12, 13]);
        assert_eq!(main[0].linked, 1);
        assert!(other[0].toggles[0].checked);
        assert!(!other[1].toggles[0].checked);
    }
}
