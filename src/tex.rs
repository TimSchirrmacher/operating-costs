//! Mitgelieferte LaTeX-Vorlagen, Syntax und Filter siehe common::tex

use common::tex::Template;

pub static TEMPLATES: [Template; 3] = [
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
