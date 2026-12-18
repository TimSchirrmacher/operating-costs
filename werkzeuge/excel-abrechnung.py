#!/usr/bin/env python3
"""Macht aus der bisherigen Excel-Tabelle "Seriendruck Betriebskosten" eine Datei für
"Abrechnung importieren" in den Nebenkosten (/nebenkosten/).

    python3 excel-abrechnung.py TABELLE.xlsm AUSGABE.json --datum 2025-07-14 \
        --einheit "WE1 - EG=Wohnung 1 EG" --einheit "WE2 - OG=Wohnung 2 OG" ...

Gelesen werden die Blätter Objekt (Zeitraum, Flächen, Kostenpositionen, Texte), Ausgaben
(Belege mit Leistungszeitraum), Wasserzählerstände (abgelesene Stände, ohne die
geschätzten Summen-Spalten), Individuell (Vorauszahlungen, Heizkosten) und Seriendruck
(Mietzeiten, Empfänger und das Ergebnis je Mieter, das nach dem Import verglichen wird).
Rechnungen in Zellen wie =1699,13*85/365 bleiben Rechnungen und gehen genau ein.

Nur Python-Standardbibliothek; die Tabelle wird als ZIP mit XML gelesen.
"""

import argparse
import datetime
import json
import re
import sys
import xml.etree.ElementTree as ET
import zipfile

NS = {
    "m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "r": "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
}

# Kostenpositionen der Tabelle: Name in Objekt!A → Betriebskostenart nach § 2 BetrKV
COST_TYPES = {
    "Grundsteuer": 1,
    "Wasser": 2,
    "Schmutzwasser": 3,
    "Niederschlagwasser": 3,
    "Heizungskosten": 4,
    "Abfallgebühren": 8,
    "Straßenreinigung": 8,
    "Strom allgemein": 11,
    "Versicherung": 13,
}
# Spalten C bis H im Blatt Ausgaben, in der Reihenfolge der Zeilen 10 bis 15 im Blatt Objekt
COST_COLUMNS = ["C", "D", "E", "F", "G", "H"]
KEYS = {
    "m² Wohnfläche": "area",
    "m³ Verbrauch": "consumption",
    "lt. Abrechnung": "direct",
    "je Wohneinheit": "units",
}


def load(path):
    z = zipfile.ZipFile(path)
    strings = []
    if "xl/sharedStrings.xml" in z.namelist():
        for si in ET.fromstring(z.read("xl/sharedStrings.xml")).findall("m:si", NS):
            strings.append("".join(t.text or "" for t in si.iter("{%s}t" % NS["m"])))
    book = ET.fromstring(z.read("xl/workbook.xml"))
    rels = {
        r.get("Id"): r.get("Target")
        for r in ET.fromstring(z.read("xl/_rels/workbook.xml.rels"))
    }
    sheets = {}
    for sheet in book.find("m:sheets", NS):
        target = rels[sheet.get("{%s}id" % NS["r"])]
        target = target if target.startswith("xl/") else "xl/" + target.lstrip("/")
        cells = {}
        for c in ET.fromstring(z.read(target)).iter("{%s}c" % NS["m"]):
            v, f = c.find("m:v", NS), c.find("m:f", NS)
            value = None
            if v is not None:
                value = v.text
                if c.get("t") == "s":
                    value = strings[int(value)]
                elif c.get("t") in (None, "n"):
                    value = float(value)
            formula = f.text if f is not None and f.get("t") != "shared" else None
            if value not in (None, ""):
                cells[c.get("r")] = (value, formula)
        sheets[sheet.get("name")] = cells
    return sheets


def cell(sheet, ref):
    return sheet.get(ref, (None, None))


def value(sheet, ref):
    return cell(sheet, ref)[0]


def iso(serial):
    return (datetime.date(1899, 12, 30) + datetime.timedelta(days=int(serial))).isoformat()


def comma(number):
    """Zahl mit Dezimalkomma, höchstens so viele Stellen wie nötig"""
    text = ("%.6f" % number).rstrip("0").rstrip(".")
    return text.replace(".", ",")


def cents(number):
    return ("%.2f" % round(number + 1e-9, 2)).replace(".", ",")


def formula_text(formula):
    """Excel-Rechnung "1699.13*85/365" → "1699,13*85/365"; nur Zahlen und + - * / ( )"""
    text = formula.replace(" ", "")
    if not re.fullmatch(r"[0-9.+\-*/()]+", text):
        return None
    return text.replace(".", ",")


def amount(sheet, ref):
    """Betrag einer Zelle: (Betrag, Rechnung)"""
    number, formula = cell(sheet, ref)
    if not isinstance(number, float):
        return None, None
    rechnung = formula_text(formula) if formula else None
    return cents(number), rechnung or ""


def column_letters(ref):
    return re.match(r"[A-Z]+", ref).group(0)


def row_number(ref):
    return int(re.search(r"\d+", ref).group(0))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("tabelle")
    parser.add_argument("ausgabe")
    parser.add_argument("--datum", required=True, help="Datum der Schreiben, JJJJ-MM-TT")
    parser.add_argument(
        "--einheit",
        action="append",
        default=[],
        help='Name in der Tabelle=Name unter Objekte, z. B. "WE1 - EG=Wohnung 1 EG"',
    )
    parser.add_argument("--objekt", help="Name des Objekts, sonst Objekt!B3")
    args = parser.parse_args()
    names = dict(item.split("=", 1) for item in args.einheit)
    unit = lambda name: names.get(name.strip(), name.strip())

    sheets = load(args.tabelle)
    objekt, ausgaben = sheets["Objekt"], sheets["Ausgaben"]
    individuell, serien = sheets["Individuell"], sheets["Seriendruck"]
    staende = sheets["Wasserzählerstände"]
    period = (value(objekt, "B1"), value(objekt, "C1"))
    von, bis = iso(period[0]), iso(period[1])

    # Einheiten mit Wohnfläche (Zeile 4 und 5)
    einheiten = []
    for col in "BCDEFGHIJKLMN":
        name, area = value(objekt, f"{col}4"), value(objekt, f"{col}5")
        if name and isinstance(area, float):
            einheiten.append(unit(name))

    # Kostenpositionen (ab Zeile 10) mit der Summe im Zeitraum
    positionen, belege = [], []
    for index, row in enumerate(range(10, 30)):
        name = value(objekt, f"A{row}")
        if not name:
            break
        key = KEYS[value(objekt, f"B{row}")]
        position = {
            "name": name,
            "schluessel": key,
            "kostenart": COST_TYPES.get(name),
            "reihenfolge": (index + 1) * 10,
        }
        if key == "consumption":
            position["zaehlerart"] = "Wasser"
            position["messeinheit"] = "m³"
        total, formula = cell(objekt, f"C{row}")
        if isinstance(total, float):
            position["summe"] = cents(total)
            # Rechnung für genau diesen Zeitraum, z. B. Wasser oder Allgemeinstrom
            if formula and "AnteiligeAusgaben" not in formula:
                belege.append(
                    {
                        "position": name,
                        "von": von,
                        "bis": bis,
                        "betrag": cents(total),
                        "rechnung": formula_text(formula) or "",
                        "notiz": f"Rechnung {von[:7]} bis {bis[:7]} laut Tabelle",
                    }
                )
        positionen.append(position)

    # Belege aus dem Blatt Ausgaben
    cost_names = [value(objekt, f"A{row}") for row in range(10, 16)]
    rows = sorted({row_number(ref) for ref in ausgaben if row_number(ref) > 1})
    for row in rows:
        start, end = value(ausgaben, f"A{row}"), value(ausgaben, f"B{row}")
        if not isinstance(start, float) or not isinstance(end, float):
            continue
        for col, name in zip(COST_COLUMNS, cost_names):
            betrag, rechnung = amount(ausgaben, f"{col}{row}")
            if betrag is None:
                continue
            beleg = {
                "position": name,
                "von": iso(start),
                "bis": iso(end),
                "betrag": betrag,
                "notiz": f"Tabelle Ausgaben, Zeile {row}",
            }
            if rechnung:
                beleg["rechnung"] = rechnung
            belege.append(beleg)

    # Zähler: abgelesene Stände, ohne die Summen-Spalten (dort geschätzt)
    zaehler = []
    heads = {
        column_letters(ref): v
        for ref, (v, _) in staende.items()
        if row_number(ref) == 1 and isinstance(v, str)
    }
    for col, head in sorted(heads.items(), key=lambda kv: (len(kv[0]), kv[0])):
        if col == "A" or head.endswith("Summe"):
            continue
        parts = [p.strip() for p in head.split(" - ")]
        if head.lower().startswith("wasserzähler gesamt"):
            einheit, name = "Hauptzähler", "Gesamt"
        elif len(parts) == 3:
            einheit, name = unit(f"{parts[0]} - {parts[1]}"), parts[2]
        else:
            einheit = unit(next((n for n in names if n.startswith(parts[0] + " ")), parts[0]))
            name = parts[-1]
        name = name.replace("Waschmachine", "Waschmaschine")
        readings = []
        for ref, (v, formula) in staende.items():
            if column_letters(ref) != col or row_number(ref) == 1 or formula:
                continue
            if isinstance(v, float):
                readings.append({"datum": iso(value(staende, f"A{row_number(ref)}")), "stand": comma(v)})
        readings.sort(key=lambda r: r["datum"])
        zaehler.append(
            {"einheit": einheit, "zaehlerart": "Wasser", "zaehler": name, "messeinheit": "m³", "staende": readings}
        )

    # Mietverhältnisse und Leerstand aus dem Seriendruck, Einzelbeträge aus Individuell
    head = {column_letters(ref): v for ref, (v, _) in serien.items() if row_number(ref) == 1}
    col = {v: k for k, v in head.items()}
    get = lambda row, name: value(serien, f"{col[name]}{row}")
    mietverhaeltnisse = []
    for row in range(2, 200):
        mieter = get(row, "Mietername")
        if not mieter:
            continue
        leerstand = mieter == "Leerstand"
        anrede = get(row, "Anrede") or ""
        name = get(row, "Adresszeile0") if anrede in ("Herr", "Frau", "Familie") else mieter
        heizung = value(individuell, f"E{row}")
        entry = {
            "einheit": unit(get(row, "Einheit")),
            "mieter": "Leerstand" if leerstand else name,
            "von": iso(get(row, "MietzeitraumBegin")),
            "bis": iso(get(row, "MietzeitraumEnde")),
        }
        if leerstand:
            entry["leerstand"] = True
        else:
            entry["sprache"] = "de"
            entry["empfaenger"] = "\n".join(
                get(row, f"Adresszeile{i}") for i in range(3) if get(row, f"Adresszeile{i}")
            )
            entry["anrede"] = f"Hallo {anrede} {mieter},"
            total, formula = cell(individuell, f"D{row}")
            entry["vorauszahlungen"] = formula_text(formula) if formula else cents(total)
            entry["vorauszahlungen_text"] = re.sub(
                r"\s*\*\s*", " × ", str(get(row, "Vorauszahlungen")).replace("+", " + ")
            ).strip()
            if not entry["vorauszahlungen_text"].endswith("€"):
                entry["vorauszahlungen_text"] += " €"
            entry["anpassung"] = "nein"
        if isinstance(heizung, float):
            entry["einzelbetraege"] = {"Heizungskosten": cents(heizung)}
        erwartet = {"kosten": cents(get(row, "SummeBetriebskosten"))}
        if not leerstand:
            erwartet["vorauszahlungen"] = cents(get(row, "SummeVorrauszahlungen"))
            erwartet["ergebnis"] = cents(get(row, "Summe"))
        entry["erwartet"] = erwartet
        mietverhaeltnisse.append(entry)

    # Heizungskosten: Summe aller Einzelbeträge, auch des Leerstands
    for position in positionen:
        if position["schluessel"] == "direct" and "summe" not in position:
            total = sum(
                float(m["einzelbetraege"][position["name"]].replace(",", "."))
                for m in mietverhaeltnisse
                if position["name"] in m.get("einzelbetraege", {})
            )
            position["summe"] = cents(total)

    text = lambda ref: (value(objekt, ref) or "").strip()
    bundle = {
        "art": "nebenkostenabrechnung",
        "version": 1,
        "objekt": args.objekt or value(objekt, "B3"),
        "von": von,
        "bis": bis,
        "datum": args.datum,
        "einheiten": einheiten,
        "einstellungen": {
            "hinweis": text("B20"),
            "text_nachzahlung": text("B26"),
            "text_guthaben": text("B27"),
            "schwelle": cents(value(objekt, "B22")),
            "rundung": cents(value(objekt, "B23")),
        },
        "positionen": positionen,
        "belege": belege,
        "zaehler": zaehler,
        "mietverhaeltnisse": mietverhaeltnisse,
    }
    with open(args.ausgabe, "w", encoding="utf-8") as out:
        json.dump(bundle, out, ensure_ascii=False, indent=2)
        out.write("\n")
    print(
        f"{args.ausgabe}: {von} bis {bis}, {len(positionen)} Positionen, {len(belege)} Belege, "
        f"{len(zaehler)} Zähler, {len(mietverhaeltnisse)} Abschnitte",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
