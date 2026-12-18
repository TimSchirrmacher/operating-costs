//! LaTeX-Vorlagen der Abrechnungen mit minijinja. Damit sich die Syntax nicht mit LaTeX beißt:
//! `<< wert >>` für Werte, `<% if … %>` für Anweisungen und `<# … #>` für Kommentare.
//! Jeder Wert aus den Daten wird für LaTeX maskiert, außer der Ausgabe der Filter unten.
//! Eigene Vorlagen im Datenverzeichnis unter `vorlagen/` ersetzen die mitgelieferten.

use std::path::{Path, PathBuf};

use minijinja::{
    AutoEscape, Environment, Error, ErrorKind, State, UndefinedBehavior, Value, syntax,
};

use crate::{date::Date, format};

pub struct Template {
    pub name: &'static str,
    pub description: &'static str,
    source: &'static str,
}

pub const TEMPLATES: [Template; 3] = [
    Template {
        name: "rahmen.tex",
        description: "Briefbogen: Absender, Fußzeile und die Schleife über alle Schreiben einer Datei",
        source: include_str!("../vorlagen/rahmen.tex"),
    },
    Template {
        name: "abrechnung.tex",
        description: "Ein Schreiben: Anschreiben mit Ergebnis, Anpassung der Vorauszahlung und die Abrechnung als Tabelle",
        source: include_str!("../vorlagen/abrechnung.tex"),
    },
    Template {
        name: "abrechnung.en.tex",
        description: "Dasselbe auf Englisch, für Mietverhältnisse mit Sprache Englisch",
        source: include_str!("../vorlagen/abrechnung.en.tex"),
    },
];

pub fn builtin(name: &str) -> Option<&'static str> {
    TEMPLATES
        .iter()
        .find(|template| template.name == name)
        .map(|template| template.source)
}

/// Vorlagen: eigene aus dem Verzeichnis, sonst die mitgelieferten
pub struct Templates {
    dir: PathBuf,
}

impl Templates {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Pfad einer eigenen Vorlage, nur für bekannte Namen
    pub fn custom_path(&self, name: &str) -> Option<PathBuf> {
        builtin(name).map(|_| self.dir.join(name))
    }

    pub fn is_custom(&self, name: &str) -> bool {
        self.custom_path(name).is_some_and(|path| path.is_file())
    }

    pub fn source(&self, name: &str) -> Option<String> {
        let custom = self.custom_path(name)?;
        std::fs::read_to_string(custom)
            .ok()
            .or_else(|| builtin(name).map(str::to_owned))
    }

    /// Rendert eine Vorlage. `replacement` ersetzt eine Vorlage durch einen neuen Text, um ihn
    /// vor dem Speichern zu prüfen.
    pub fn render(
        &self,
        name: &str,
        context: &serde_json::Value,
        replacement: Option<(&str, &str)>,
    ) -> Result<String, String> {
        let env = self.environment(replacement).map_err(describe)?;
        let template = env.get_template(name).map_err(describe)?;
        template
            .render(Value::from_serialize(context))
            .map_err(describe)
    }

    fn environment(
        &self,
        replacement: Option<(&str, &str)>,
    ) -> Result<Environment<'static>, Error> {
        let mut env = Environment::new();
        env.set_syntax(
            syntax::SyntaxConfig::builder()
                .block_delimiters("<%", "%>")
                .variable_delimiters("<<", ">>")
                .comment_delimiters("<#", "#>")
                .build()?,
        );
        env.set_trim_blocks(true);
        env.set_lstrip_blocks(true);
        env.set_keep_trailing_newline(true);
        env.set_undefined_behavior(UndefinedBehavior::Strict);
        // Eigene Art der Maskierung: so gelten auch mitgeschnittene Blöcke (set, Makros) als
        // fertiges LaTeX und werden nicht ein zweites Mal maskiert.
        env.set_auto_escape_callback(|_| AutoEscape::Custom("tex"));
        env.set_formatter(|out, _state, value| {
            if value.is_none() || value.is_undefined() {
                return Ok(());
            }
            let text = value.to_string();
            if value.is_safe() {
                out.write_str(&text)?;
            } else {
                out.write_str(&escape(&text))?;
            }
            Ok(())
        });
        add_filters(&mut env);

        let dir = self.dir.clone();
        let replacement = replacement.map(|(name, source)| (name.to_owned(), source.to_owned()));
        env.set_loader(move |name| {
            if let Some((replaced, source)) = &replacement
                && replaced == name
            {
                return Ok(Some(source.clone()));
            }
            let Some(source) = builtin(name) else {
                return Ok(None);
            };
            match std::fs::read_to_string(dir.join(name)) {
                Ok(custom) => Ok(Some(custom)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Ok(Some(source.to_owned()))
                }
                Err(error) => Err(Error::new(
                    ErrorKind::InvalidOperation,
                    format!("Vorlage {name} nicht lesbar: {error}"),
                )),
            }
        });
        Ok(env)
    }
}

/// Fehler mit Vorlage und Zeile, z. B. „undefined value (in index.tex:12)“
fn describe(error: Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

/// Maskiert Text für LaTeX. Zeilenumbrüche werden zu Leerzeichen, dafür gibt es den Filter
/// `zeilen`.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' => out.push_str(r"\textbackslash{}"),
            '{' | '}' | '$' | '&' | '#' | '_' | '%' => {
                out.push('\\');
                out.push(c);
            }
            '^' => out.push_str(r"\textasciicircum{}"),
            '~' => out.push_str(r"\textasciitilde{}"),
            // Mit babel ngerman ist " ein Kürzel für Umlaute und Trennhilfen
            '"' => out.push_str(r"\textquotedbl{}"),
            '<' => out.push_str(r"\textless{}"),
            '>' => out.push_str(r"\textgreater{}"),
            '|' => out.push_str(r"\textbar{}"),
            '€' => out.push_str(r"\euro{}"),
            // Sonderleerzeichen und unsichtbare Zeichen aus Word/Excel kennt pdflatex nicht
            '\u{a0}' => out.push('~'),
            '\u{2009}' | '\u{200a}' | '\u{202f}' => out.push_str(r"\,"),
            '\u{2000}'..='\u{2008}' | '\u{205f}' | '\u{3000}' => out.push(' '),
            '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => {}
            '\u{2010}' | '\u{2011}' => out.push('-'),
            '\u{2212}' => out.push_str(r"\textminus{}"),
            '\n' | '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn safe(text: String) -> Value {
    Value::from_safe_string(text)
}

fn date_arg(value: &str) -> Result<Date, Error> {
    Date::parse(value)
        .or_else(|| Date::parse_month(value))
        .ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidOperation,
                format!("„{value}“ ist kein Datum (JJJJ-MM-TT)"),
            )
        })
}

/// Englisch, wenn `sprache` oder `brief.sprache` „en“ ist
fn english(state: &State) -> bool {
    let language = state.lookup("sprache").or_else(|| {
        state
            .lookup("brief")
            .and_then(|brief| brief.get_attr("sprache").ok())
    });
    language.is_some_and(|value| value.as_str() == Some("en"))
}

fn number(state: &State, text: String) -> String {
    if english(state) {
        format::english(&text)
    } else {
        text
    }
}

/// Die Filter richten sich nach der Sprache des Schreibens: Deutsch „1.234,56 €“,
/// „16.12.2026“, Englisch „€1,234.56“, „16 December 2026“.
fn add_filters(env: &mut Environment<'static>) {
    // Cent als Betrag mit Euro-Zeichen: 123456 → 1.234,56 €
    env.add_filter("euro", |state: &State, cents: i64| {
        let amount = number(state, format::amount(cents));
        safe(if english(state) {
            format!(r"\euro{{}}{amount}")
        } else {
            format!(r"{amount}~\euro{{}}")
        })
    });
    // Cent als Betrag ohne Zeichen: 123456 → 1.234,56
    env.add_filter("betrag", |state: &State, cents: i64| {
        number(state, format::amount(cents))
    });
    // Hundertstel ohne überflüssige Nullen: 12140 → 121,4
    env.add_filter("zahl", |state: &State, hundredths: i64| {
        number(state, format::decimal(hundredths))
    });
    // Hundertstel Prozent: 297 → 2,97 %
    env.add_filter("prozent", |state: &State, hundredths: i64| {
        safe(format!(
            r"{}~\%",
            number(state, format::decimal(hundredths))
        ))
    });
    // Hundertstel m²: 7250 → 72,5 m²
    env.add_filter("flaeche", |state: &State, hundredths: i64| {
        safe(format!(
            r"{}~m\textsuperscript{{2}}",
            number(state, format::decimal(hundredths))
        ))
    });
    // 2026-12-16 → 16.12.2026, englisch 16 December 2026
    env.add_filter(
        "datum",
        |state: &State, value: &str| -> Result<String, Error> {
            let date = date_arg(value)?;
            Ok(if english(state) {
                date.long_en()
            } else {
                date.to_string()
            })
        },
    );
    // 2026-12-16 → 16. Dezember 2026
    env.add_filter(
        "datum_lang",
        |state: &State, value: &str| -> Result<String, Error> {
            let date = date_arg(value)?;
            Ok(if english(state) {
                date.long_en()
            } else {
                date.long()
            })
        },
    );
    // 2027-03-01 oder 2027-03 → März 2027
    env.add_filter(
        "monat",
        |state: &State, value: &str| -> Result<String, Error> {
            let date = date_arg(value)?;
            Ok(if english(state) {
                date.month_name_en()
            } else {
                date.month_name()
            })
        },
    );
    // Mehrzeiliger Text mit Zeilenumbrüchen, z. B. die Anschrift
    env.add_filter("zeilen", |value: &str| {
        let lines: Vec<String> = value
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(escape)
            .collect();
        safe(lines.join("\\\\\n"))
    });
    // Mehrzeiliger Text als Absätze: Leerzeilen trennen Absätze, einfache Umbrüche bleiben
    env.add_filter("absaetze", |value: &str| {
        let paragraphs: Vec<String> = value
            .replace("\r\n", "\n")
            .split("\n\n")
            .map(|paragraph| {
                paragraph
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(escape)
                    .collect::<Vec<_>>()
                    .join("\\\\\n")
            })
            .filter(|paragraph| !paragraph.is_empty())
            .collect();
        safe(paragraphs.join("\n\n"))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_latex() {
        assert_eq!(
            escape(r"50% & $5 #1 a_b {x} \ ~ ^ €"),
            r"50\% \& \$5 \#1 a\_b \{x\} \textbackslash{} \textasciitilde{} \textasciicircum{} \euro{}"
        );
        assert_eq!(escape("Zeile\nzwei"), "Zeile zwei");
        assert_eq!(
            escape("z.\u{202f}B. 5\u{a0}m² a\u{200b}b \u{2212}3"),
            r"z.\,B. 5~m² ab \textminus{}3"
        );
    }

    #[test]
    fn renders_with_custom_syntax_and_filters() {
        let templates = Templates::new(PathBuf::from("/nicht/vorhanden"));
        let source = "<# Kommentar #>\n<% set x %><< name >>!<% endset %>\n<< x >>|<< name >>|<< 123456|euro >>|<< \"2027-03-01\"|monat >>|<< text|zeilen >>\n";
        let context = serde_json::json!({ "name": "M & M", "text": "Herr X\n\nWeg_1" });
        let rendered = templates
            .render("abrechnung.tex", &context, Some(("abrechnung.tex", source)))
            .unwrap();
        assert_eq!(
            rendered,
            "M \\& M!|M \\& M|1.234,56~\\euro{}|März 2027|Herr X\\\\\nWeg\\_1\n"
        );
        let error = templates
            .render(
                "abrechnung.tex",
                &context,
                Some(("abrechnung.tex", "<< fehlt >>")),
            )
            .unwrap_err();
        assert!(error.contains("undefined"), "{error}");
    }

    #[test]
    fn filters_follow_language_of_letter() {
        let templates = Templates::new(PathBuf::from("/nicht/vorhanden"));
        let source =
            "<% for brief in briefe %><< brief.betrag|euro >> << brief.datum|datum >>;<% endfor %>";
        let context = serde_json::json!({ "briefe": [
            { "sprache": "de", "betrag": 123456, "datum": "2027-03-01" },
            { "sprache": "en", "betrag": 123456, "datum": "2027-03-01" },
        ]});
        let rendered = templates
            .render("rahmen.tex", &context, Some(("rahmen.tex", source)))
            .unwrap();
        assert_eq!(
            rendered,
            "1.234,56~\\euro{} 01.03.2027;\\euro{}1,234.56 1 March 2027;"
        );
    }
}
