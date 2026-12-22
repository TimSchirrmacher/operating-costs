//! Rahmen der Oberfläche aus common, dazu Pfad, Gestaltung, Skripte und was die Schreiben brauchen

use std::sync::Arc;

use anyhow::Result;
pub use common::web::*;
use common::{builder::Builder, config::LetterConfig, store::Store, tex::Templates};

use crate::tex::TEMPLATES;

pub static UI: Ui = Ui {
    base: "/nebenkosten",
    css: include_str!("../static/app.css"),
    scripts: &[],
};

/// Ordner der Schreiben im Datenverzeichnis
pub const FOLDER: &str = "abrechnungen";
/// Ordner der hochgeladenen Bescheide
pub const BESCHEIDE: &str = "bescheide";

pub struct AppState {
    core: Core,
    pub files: Store,
    pub templates: Templates,
    pub builder: Builder,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(config: &LetterConfig) -> Result<Shared> {
        Ok(Arc::new(Self {
            core: Core::new(config)?,
            files: Store::new(config.data_dir.clone(), FOLDER, &[BESCHEIDE]),
            templates: Templates::new(config.data_dir.join("vorlagen"), &TEMPLATES),
            builder: Builder::new(&config.builder_url)?,
        }))
    }
}

impl HasCore for AppState {
    fn core(&self) -> &Core {
        &self.core
    }
}

impl std::ops::Deref for AppState {
    type Target = Core;

    fn deref(&self) -> &Core {
        &self.core
    }
}
