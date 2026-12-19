//! Dateien im Datenverzeichnis: `abrechnungen/<Jahr>/<Name>.tex` und `.pdf` je Schreiben,
//! eigene Vorlagen unter `vorlagen/`, Bescheide mit Vorschaubild unter `bescheide/`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Legt die Verzeichnisse an und prüft, ob der Service schreiben darf
    pub async fn prepare(&self) -> Result<()> {
        for dir in ["abrechnungen", "vorlagen", BESCHEIDE] {
            let path = self.root.join(dir);
            tokio::fs::create_dir_all(&path)
                .await
                .with_context(|| format!("{} nicht beschreibbar", path.display()))?;
        }
        let probe = self.root.join(".schreibtest");
        tokio::fs::write(&probe, b"")
            .await
            .with_context(|| format!("{} nicht beschreibbar", self.root.display()))?;
        tokio::fs::remove_file(probe).await?;
        Ok(())
    }

    /// Pfad ohne Endung, z. B. "abrechnungen/2026/0007_2026-07-10_Betriebskosten_Mustermann"
    pub fn name(id: i32, date: &str, kind: &str, tenant: &str) -> String {
        let year = date.get(..4).unwrap_or("0000");
        format!("abrechnungen/{year}/{id:04}_{date}_{kind}_{}", slug(tenant))
    }

    fn path(&self, name: &str, extension: &str) -> Result<PathBuf> {
        let valid = name.starts_with("abrechnungen/")
            && !name.contains("..")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/-_".contains(c));
        if !valid {
            bail!("ungültiger Dateiname {name}");
        }
        Ok(self.root.join(format!("{name}.{extension}")))
    }

    /// Schreibt beide Dateien, jeweils erst unter einem vorläufigen Namen
    pub async fn save(&self, name: &str, tex: &str, pdf: &[u8]) -> Result<()> {
        for (extension, content) in [("tex", tex.as_bytes()), ("pdf", pdf)] {
            let path = self.path(name, extension)?;
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir).await?;
            }
            let partial = path.with_extension(format!("{extension}.neu"));
            tokio::fs::write(&partial, content)
                .await
                .with_context(|| format!("{} nicht beschreibbar", partial.display()))?;
            tokio::fs::rename(&partial, &path).await?;
        }
        Ok(())
    }

    pub async fn read(&self, name: &str, extension: &str) -> Result<Option<Vec<u8>>> {
        match tokio::fs::read(self.path(name, extension)?).await {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Datei eines Bescheids, z. B. "bescheide/00012.pdf"
    fn scan_path(&self, name: &str) -> Result<PathBuf> {
        let valid = name.strip_prefix("bescheide/").is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with('.')
                && rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        }) && !name.contains("..");
        if !valid {
            bail!("ungültiger Dateiname {name}");
        }
        Ok(self.root.join(name))
    }

    pub async fn save_scan(&self, name: &str, content: &[u8]) -> Result<()> {
        let path = self.scan_path(name)?;
        let partial = path.with_extension("neu");
        tokio::fs::write(&partial, content)
            .await
            .with_context(|| format!("{} nicht beschreibbar", partial.display()))?;
        tokio::fs::rename(&partial, &path).await?;
        Ok(())
    }

    pub async fn read_scan(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match tokio::fs::read(self.scan_path(name)?).await {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn delete_scan(&self, name: &str) -> Result<()> {
        if name.is_empty() {
            return Ok(());
        }
        match tokio::fs::remove_file(self.scan_path(name)?).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        for extension in ["tex", "pdf"] {
            match tokio::fs::remove_file(self.path(name, extension)?).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

/// Verzeichnis der Bescheide
pub const BESCHEIDE: &str = "bescheide";

/// Für Dateinamen: "Studenten-WG Akhtar, Ali" → "Studenten-WG-Akhtar-Ali"
pub fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        let mapped = match c {
            'ä' => "ae",
            'ö' => "oe",
            'ü' => "ue",
            'Ä' => "Ae",
            'Ö' => "Oe",
            'Ü' => "Ue",
            'ß' => "ss",
            _ => "",
        };
        if !mapped.is_empty() {
            slug.push_str(mapped);
        } else if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(40).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "Mieter".to_owned()
    } else {
        slug.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_files() {
        assert_eq!(
            slug("Studenten-WG Akhtar, Ali & Ägha"),
            "Studenten-WG-Akhtar-Ali-Aegha"
        );
        assert_eq!(slug("§§"), "Mieter");
        assert_eq!(
            Store::name(7, "2026-07-10", "Betriebskosten", "Müller"),
            "abrechnungen/2026/0007_2026-07-10_Betriebskosten_Mueller"
        );
        let store = Store::new(PathBuf::from("/data"));
        assert!(store.path("abrechnungen/../x", "pdf").is_err());
        assert!(store.path("vorlagen/x", "pdf").is_err());
        assert!(store.scan_path("bescheide/00012.pdf").is_ok());
        assert!(store.scan_path("bescheide/../x.pdf").is_err());
        assert!(store.scan_path("bescheide/").is_err());
        assert!(store.scan_path("vorlagen/x.tex").is_err());
    }
}
