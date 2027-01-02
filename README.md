# operating-costs

Betriebskostenabrechnung unter `/nebenkosten/`. Teil von [immobilien-stack](https://github.com/TimSchirrmacher/immobilien-stack). Ersetzt die Excel-Tabelle mit Word-Seriendruck: dieselbe Rechnung, die Schreiben aus LaTeX-Vorlagen.

Ablauf je Objekt:

1. **Kostenpositionen** anlegen, je Zeile der Abrechnung eine, mit Umlageschlüssel, Betriebskostenart nach § 2 BetrKV und Abrechnungsart (für welchen Zeitraum eine Zahlung gilt). Am schnellsten aus den Betriebskosten-Kategorien von [category-rules](https://github.com/TimSchirrmacher/category-rules): Wasser und Entwässerung nach Verbrauch, Heizung und Warmwasser als Einzelbetrag, sonst nach Wohnfläche; jede Position ist dann mit ihrer Kategorie verknüpft.
   **Kategorien zuordnen** (Seite des Objekts oder der Belege): je Umsatz-Kategorie die Kostenpositionen ankreuzen. Eine Kategorie kann zu mehreren Positionen gehören (Grundbesitzabgaben zu Grundsteuer und Straßenreinigung), eine Position mehrere Kategorien haben (zwei Versicherer). Oben stehen die Betriebskosten-Kategorien des Objekts und ohne Objekt, unter „Weitere Kategorien“ die mit anderem Zweck, sortiert nach dessen Prio, und die anderer Objekte; Mieteingänge und die Kostenart Abrechnung (Nach- und Rückzahlungen) fehlen.
2. **Belege** mit Leistungszeitraum erfassen. Vorgeschlagen werden die Umsätze der Kategorien, die einer Position zugeordnet sind, und die noch kein Beleg sind; „Übernehmen“ füllt Betrag, die erste passende Position und den Leistungszeitraum vor. Der richtet sich nach der **Abrechnungsart** der Position (monatlich, vierteljährlich, halbjährlich, jährlich): ein Umsatz setzt die Belege seiner Art fort (gleicher Empfänger, Betrag höchstens 25 % anders), so behalten zwei Versicherungen ihre eigenen Versicherungsjahre und eine Jahresrechnung verdrängt keinen monatlichen Abschlag. Ohne Vorgänger zählt Monat, Quartal oder Halbjahr der Buchung, jährlich zwölf Monate ab dem Buchungsmonat. „Zeiträume neu bestimmen“ rechnet das für alle Belege aus Umsätzen nach (Belege von Hand bleiben). „Alle übernehmen“ macht das für alle Vorschläge auf einmal, außer für Umsätze, deren Kategorie mehreren Positionen zugeordnet ist. „Ignorieren“ blendet einen Umsatz aus. Nach dem Speichern bleibt die Seite im angezeigten Zeitraum. Als Betrag geht auch eine Rechnung wie `(237*2,11+156,6)*1,07`; sie bleibt beim Beleg stehen. Die Übersicht zeigt je Position die Kosten im Zeitraum und ob die Belege ihn lückenlos abdecken. Aufgeteilte Belege zählen dabei wie in der Abrechnung bei den Unterpositionen; bei der Sammelposition steht nur, was nicht aufgeteilt oder nicht umgelegt ist.
3. **Zähler und Ablesungen**, wenn nach Verbrauch verteilt wird. Mehrere Zähler derselben Art in einer Einheit werden addiert (Bad und Waschmaschine), ein Hauptzähler ohne Einheit dient zur Kontrolle. Ein Zählertausch ist ein ausgebauter und ein neuer Zähler. Stände müssen steigen und in die Einbauzeit fallen. Zähler mit eigenem Vertrag des Mieters (eingestellt in meters) zählen nicht mit.
4. **Abrechnung** für einen Zeitraum von höchstens zwölf Monaten anlegen, die Einheiten wählen. Für jedes Mietverhältnis darin entsteht ein Schreiben; Empfänger und Anrede kommen aus dem letzten Schreiben an diese Mieter (auch aus [rent-letters](https://github.com/TimSchirrmacher/rent-letters)), die Anrede nur bei gleicher Sprache. Die Sprache (Deutsch oder Englisch) kommt aus dem Mietverhältnis in rent-check und lässt sich je Schreiben ändern; englische Schreiben nutzen die englischen Texte der Abrechnung (Zahlungshinweise, Hinweis, Gruß, mit englischen Vorgaben). Einzelbeträge wie Heizkosten laut Heizkostenabrechnung werden in einer Tabelle für alle Mieter eingetragen.
5. **Schreiben erzeugen**, einzeln oder alle auf einmal, und als ein PDF drucken. Die Seite der Abrechnung zeigt Ergebnis je Mieter, Verteilung je Position, Leerstand, Fehlendes und veraltete Schreiben.

**Sammelpositionen** für Rechnungen, die mehrere Kostenarten enthalten, etwa die Grundbesitzabgaben (Grundsteuer, Schmutz- und Niederschlagswasser, Abfall, Straßenreinigung): Die Belege, also die Abschläge, gehören zur Sammelposition; ihre Unterpositionen (Feld „Teil von“) haben eigenen Schlüssel und eigene Betriebskostenart. Aufgeteilt wird **je Beleg**: Seine Seite führt alle Unterpositionen auf, mit ihrem Betrag in diesem Beleg; was zur Summe fehlt, wird nicht umgelegt. Ein Beleg ohne eigene Aufteilung übernimmt die eines früheren oder späteren Belegs über genau dieselbe Summe, der zeitlich nächste gilt. Ändert sich der Betrag eines Belegs, passt seine Aufteilung nicht mehr und er übernimmt eine andere oder ist wieder offen.
Schneller geht es mit einem **Bescheid** als PDF oder Foto (JPEG, PNG, WebP; HEIC bitte als JPEG), hochgeladen auf der Seite des Belegs oder der Sammelposition: Der Service liest die Beträge (Text aus dem PDF, sonst Texterkennung, auch bei Schwarzweiß-Scans, mit [ocrs](https://github.com/robertknight/ocrs), Code und Modelle in `common` von immobilien-stack, läuft im Service ohne Netz). Enthält er eine Tabelle der Fälligkeiten (Termine als Spalten, Abgaben als Zeilen), wird jeder Termin eine Rate mit ihren Beträgen; verlesene Ziffern gleicht der Service über die Summen der Zeilen und Spalten ab und meldet, wenn sie nicht aufgehen. Eine Liste der Fälligkeiten ohne Aufteilung teilt die Jahresbeträge auf die Raten. Komponenten ohne Unterposition ordnet man einmal zu, vorgeschlagen nach dem vorigen Bescheid, nach Stichwörtern (Grundsteuer, Schmutzwasser, Niederschlag, Abfall/Behälter, Straßenreinigung) oder als neue Unterposition; mehrere können zur selben gehören (zwei Abfallbehälter), Mahngebühren bleiben „nicht umlegen“. Danach zeigt die Seite neben dem Bild eine Zeile je Unterposition und eine Spalte je Rate zum Prüfen. Erst „Speichern“ macht den Bescheid wirksam: Belege über die Summe einer Rate übernehmen deren Beträge, auch später erfasste. Andere Belege aus dem Zeitraum des Bescheids ohne geprüfte Aufteilung bekommen eine im Verhältnis der Beträge, etwa wenn er nur Jahresbeträge nennt, auch wenn sie bisher nach einem früheren Bescheid geschätzt waren; sie steht hinter geprüften Beträgen über dieselbe Summe zurück.
Im Schreiben stehen nur die Unterpositionen, jede als eigene Kostenposition; die Sammelposition selbst kommt dort nicht vor. Für Belege ohne Aufteilung meldet die Abrechnung einen Fehler; hat eine Unterposition zusätzlich eigene Belege, eine Warnung.

## Rechnung

Wie in der bisherigen Tabelle:

- Kosten zählen tagesgenau mit dem Teil ihres Leistungszeitraums, der in den Abrechnungszeitraum fällt (Leistungsprinzip). Die Summe einer Position wird erst am Ende auf Cent gerundet.
- **Wohnfläche** und **Wohneinheiten**: Kosten × Anteil am Schlüssel × Tage der Mietzeit ÷ Tage des Zeitraums. **Verbrauch**: Kosten × Verbrauch der Einheit ÷ Verbrauch aller Einheiten. **Einzelbetrag**: wie eingetragen.
- Eine Rechnung beim Beleg (`1699,13*85/365`) zählt genau, nicht erst auf Cent gerundet, wie die Formel in der Tabelle.
- Stände genau am Anfang oder Ende eines Abschnitts werden aus den Ablesungen davor und danach geschätzt und auf ganze Einheiten gerundet; bis zu 7 Tage daneben gilt der abgelesene Wert (mit Hinweis). Abgelesene Stände gehen vor den Schätzungen der Zählerverwaltung; deren Schätzung zu einem Stichtag gilt nur, wenn davor oder danach keine Ablesung liegt.
- Mieterwechsel teilen eine Einheit in Abschnitte nach den Mietverhältnissen aus [rent-check](https://github.com/TimSchirrmacher/rent-check). Die kennt Mietzeiten nur monatsweise und erst ab Beginn der Kontrolle; unter **Mietzeiten in dieser Abrechnung** lässt sich ein Ein- oder Auszug auf den Tag festlegen oder ein Mietverhältnis nur für diese Abrechnung anlegen (etwa eines, das vor dem Kauf endete). Leerstand trägt der Vermieter, auch Einzelbeträge wie seinen Anteil an den Heizkosten.
- Vorauszahlungen aus den Sollmieten der Eingangskontrolle, je Monat der Mietzeit (`2 × 200,00 € + 10 × 230,00 €`); je Mieter lässt sich eine abweichende Summe eintragen.
- Ergebnis = Vorauszahlungen − Kosten. Nachzahlung oder Guthaben mit dem Text aus den Einstellungen.
- **Neue Vorauszahlung** (§ 560 Abs. 4 BGB): Vorschlag ab einer Nachzahlung über der Schwelle (Standard 120 €): bisherige Vorauszahlung plus ein Zwölftel der Nachzahlung (auch wenn das Mietverhältnis erst im Zeitraum begann), abgerundet auf volle 5 €. Je Mieter: Vorschlag, eigener Betrag oder keine Anpassung; gilt ab dem Monat nach dem Schreiben oder einem gewählten Monat. Mit „eintragen“ steht sie beim Erzeugen als Sollmiete in der Eingangskontrolle (Anlass `prepayment`, mit Vermerk), auch in späteren Sollmieten mit der alten Vorauszahlung. Auf der Seite der Abrechnung lassen sich neue Vorauszahlungen auch einzeln oder alle auf einmal in die Eingangskontrolle übernehmen, wenn das beim Erzeugen nicht geschehen ist.
- **Vergleich mit dem Vorjahr:** Neben jeder Kostenposition stehen die Kosten der vorigen Abrechnung des Objekts und die Änderung ([src/compare.rs](src/compare.rs)). Waren die Zeiträume verschieden lang, ist die vorige umgerechnet. Markiert ist, was sich um mindestens 20 % und 50 € geändert hat.
- **Steuerbescheinigung** (§ 35a EStG, [src/labor.rs](src/labor.rs)): je Kostenposition haushaltsnahe Dienstleistung, Handwerkerleistung oder nicht begünstigt, vorgeschlagen nach Name und Betriebskostenart, nach der Liste im BMF-Schreiben vom 09.11.2016 (Fassung 01.09.2021, Anlage 1). Arbeitskosten stehen beim Beleg, sonst gilt der Anteil der Position; ohne beides zählt eine Dienstleistung ganz, ein Handwerkerbeleg gar nicht. Der Anteil des Mieters folgt seinem Anteil an der Position. Die Seite nach dem Muster in Anlage 2 liegt dem Schreiben bei, bei Abrechnungen von vorher erst, wenn man es dort einschaltet. Die Arbeitskosten der Heizung bescheinigt meist der Messdienst.
- **CO₂-Kosten** (CO2KostAufG, [src/co2.rs](src/co2.rs)): nur, wenn beim Objekt Gas oder Öl eingestellt ist, und ab Zeiträumen, die 2023 beginnen. Emissionen und Kosten kommen von den Rechnungen des Lieferanten. Bei Wohngebäuden bestimmt der Ausstoß je m² Wohnfläche und Jahr die Stufe (0 bis 95 % für den Vermieter), bei kürzeren Zeiträumen mit anteiligen Grenzen, sonst trägt jede Seite die Hälfte. Vorgaben wie Denkmalschutz halbieren den Anteil des Vermieters oder schließen ihn aus (§ 9). Er wird jedem Mieter im Verhältnis der Heizkosten abgezogen und im Schreiben mit Einstufung und Grundlagen erklärt (§ 7 Abs. 3). Hat der Messdienst ihn schon abgezogen, genügt diese Angabe.
- **Zahlungen** ([src/payment.rs](src/payment.rs)): Zu jedem verschickten Schreiben steht, ob Nachzahlung oder Guthaben gezahlt ist. Gesucht wird ein Jahr ab dem Datum des Schreibens in den Umsätzen mit der Kostenart Abrechnung (Zuordnung wie in [tax](https://github.com/TimSchirrmacher/tax), `common::settlements`), auch in Raten, sonst in der Kategorie der Miete: genau der Betrag oder die Miete zusammen mit ihm. Bar Gezahltes oder Verrechnetes lässt sich am Schreiben vermerken. Offenes steht 30 Tage nach dem Versand unter Aufgaben.
- Frist nach § 556 Abs. 3 BGB: zwölf Monate nach Ende des Zeitraums, auf der Übersicht markiert. Unter Aufgaben ([tasks](https://github.com/TimSchirrmacher/tasks)) steht je Objekt und abgelaufenem Zeitraum eine Erinnerung (`operating_costs.due`, [src/due.rs](src/due.rs)), bis alle Schreiben verschickt sind, auch ohne angelegte Abrechnung, wenn ein Mieter in dieser Zeit Vorauszahlungen leisten sollte. Was mit der Post rausgeht, lässt sich beim Schreiben oder für die ganze Abrechnung als verschickt vermerken (`letters.posted_on`). Bei einem verkauften Objekt bleiben die Zeiträume, die vor dem Verkauf zu Ende waren; den laufenden rechnet der Käufer ab (BGH, VIII ZR 168/03).
- **Per Mail senden**: „Mail ansehen und senden …“ bei einem erzeugten Schreiben legt einen Entwurf mit dem PDF als Anhang im Service [mail](https://github.com/TimSchirrmacher/mail) an und öffnet ihn dort (Rolle `mail_client`, wie in rent-letters). Verschickt wird erst mit „Jetzt senden“. Vorbelegt sind die E-Mail-Adressen der Mieter aus lease-contracts (Rolle `lease_contracts_reader`, sonst die des letzten Versands hier oder in rent-letters), Betreff und Begleittext; alles lässt sich ändern. Erst wenn mail die Nachricht verschickt hat, steht beim Schreiben und in der Mieterliste der Abrechnung „per Mail verschickt am TT.MM.JJJJ an …“ (`operating_costs.letters.mailed_at`, `mailed_to`); Fehler und unzustellbare Mails zeigt die Seite rot mit der Meldung des Mailservers. Nach einer unzustellbaren gilt die Abrechnung wieder als nicht verschickt, bis sie noch einmal rausgeht.

Alles mit Tests gegen die Zahlen der Abrechnungen 2024/2025 und 2025/2026 aus der Tabelle.

## Dateien

Datenverzeichnis `/data`, im Stack `/mnt/portainer/immobilien/nebenkosten` auf dem Server (`NEBENKOSTEN_PATH` in immobilien-stack):

```
abrechnungen/2026/0007_2026-07-10_Betriebskosten_Mustermann.pdf
abrechnungen/2026/0007_2026-07-10_Betriebskosten_Mustermann.tex
vorlagen/abrechnung.tex     eigene Vorlage, falls hochgeladen
bescheide/00003.pdf         hochgeladener Bescheid
bescheide/00003-vorschau.jpg  Bild daraus für die Seite zum Prüfen
```

Der Service läuft als User 65532; Schreibrechte setzt im Stack der Init-Container `letters-init`. Die Daten jedes erzeugten Schreibens stehen zusätzlich in der Datenbank; daraus entsteht das Gesamt-PDF.

## Export und Import

**Ganze Abrechnung** (Übersicht, „Abrechnung importieren“; Export auf der Seite der Abrechnung): eine JSON-Datei mit den Eingaben einer Abrechnung: Kostenpositionen, Belege, Zähler mit abgelesenen Ständen, Zeitraum, Datum, Texte der Einstellungen und Mietzeiten mit Empfänger, Anrede, Vorauszahlungen und Einzelbeträgen. Das Ergebnis rechnet die Abrechnung daraus. Vorhandene Positionen, Belege und Stände werden übernommen statt doppelt angelegt. Mietzeiten werden den Mietverhältnissen der Eingangskontrolle zugeordnet (gleiche Einheit, überlappend, gleicher Name); weicht die Zeit ab, gilt sie für diese Abrechnung, ohne Gegenstück entsteht ein Mietverhältnis nur für diese Abrechnung. Zähler gehen in die Zählerverwaltung (Rolle `meters_writer`), sonst in die eigenen. Mit einem Fehler speichert der Import nichts. Format:

```json
{"art": "nebenkostenabrechnung", "version": 1, "objekt": "Musterstr. 1",
 "von": "2025-06-01", "bis": "2026-05-31", "datum": "2026-07-10",
 "einheiten": ["Wohnung 1"],
 "einstellungen": {"schwelle": "120", "text_guthaben": "…"},
 "positionen": [{"name": "Wasser", "schluessel": "consumption", "zaehlerart": "Wasser",
                 "kostenart": 2, "abrechnung": "monthly"}],
 "belege": [{"position": "Wasser", "von": "2025-06-01", "bis": "2026-05-31",
             "betrag": "702,64", "rechnung": "(237*2,11+156,6)*1,07"},
            {"position": "Grundbesitzabgaben", "von": "2025-07-01", "bis": "2025-09-30", "betrag": "253,13",
             "aufteilung": [{"position": "Grundsteuer", "betrag": "95,00"},
                            {"position": "Abfallgebühren", "betrag": "158,13"}]}],
 "zaehler": [{"einheit": "Wohnung 1", "zaehlerart": "Wasser", "zaehler": "Bad",
              "staende": [{"datum": "2025-06-14", "stand": "3573"}]}],
 "mietverhaeltnisse": [{"einheit": "Wohnung 1", "mieter": "Erika Muster", "von": "2025-06-01",
                        "bis": "2026-05-31", "empfaenger": "Erika Muster\nMusterstr. 1\n12345 Musterstadt",
                        "anrede": "Hallo Frau Muster,", "vorauszahlungen": "12*200",
                        "einzelbetraege": {"Heizungskosten": "438,36"}},
                       {"einheit": "Wohnung 2", "mieter": "Leerstand", "leerstand": true,
                        "von": "2025-06-01", "bis": "2025-07-31",
                        "einzelbetraege": {"Heizungskosten": "41,29"}}]}
```

Unterpositionen haben in `positionen` das Feld `"teil_von": "Grundbesitzabgaben"`; die Belege der Sammelposition nennen in `aufteilung` die Beträge der Unterpositionen. Für die Steuerbescheinigung haben Positionen `"leistung"` (`household`, `craft`, `none`) und `"arbeitsanteil"` in Prozent, Belege `"arbeitskosten"`; die CO₂-Kosten stehen unter `"co2"` (`stand`, `emissionen`, `kosten`, `flaeche`). Dateien aus Versionen vor 0.16.0 mit `bescheide` lassen sich weiter einlesen.

`werkzeuge/excel-abrechnung.py` macht eine solche Datei aus der bisherigen Excel-Tabelle (Blätter Objekt, Ausgaben, Wasserzählerstände, Individuell, Seriendruck), mit Rechnungen statt gerundeter Beträge und nur den abgelesenen Ständen:

```
python3 werkzeuge/excel-abrechnung.py "Seriendruck Betriebskosten.xlsm" abrechnung.json \
    --datum 2026-07-10 --einheit "WE1 - EG=Wohnung 1 EG" --einheit "WE2 - OG=Wohnung 2 OG"
```

**Einzelne Listen**, CSV (Excel) oder JSON: Belege (`position;von;bis;betrag;rechnung;notiz;umsatz;arbeitskosten`, gleiche Belege werden übersprungen), Ablesungen (`einheit;zaehlerart;zaehler;nummer;datum;stand`, unbekannte Zähler werden angelegt), Ergebnis je Mieter und alle Anteile je Mieter und Position. Ein Import speichert nur, wenn keine Zeile einen Fehler hat.

## Vorlagen

Mitgeliefert in [vorlagen/](vorlagen): `rahmen.tex` (Briefbogen, Schleife über alle Schreiben einer Datei), `abrechnung.tex` (Anschreiben und Abrechnungsseite) und `abrechnung.en.tex` (dasselbe auf Englisch). Der Rahmen schaltet je Schreiben Sprache und Silbentrennung um (`\selectlanguage`) und bindet bei `brief.sprache` = `en` die englische Vorlage ein; so kann ein Gesamt-PDF beide Sprachen enthalten. Unter „Vorlagen“ herunterladen, ändern und hochladen; vor dem Speichern werden zwei Beispielabrechnungen gebaut (Nachzahlung mit Anpassung, Guthaben mit Teilzeitraum).

Syntax wie in rent-letters: `<< wert|filter >>`, `<% if … %>`, `<% for … %>`, `<# Kommentar #>`. Werte aus den Daten werden für LaTeX maskiert. Filter: `euro`, `betrag`, `zahl`, `prozent`, `flaeche`, `datum`, `datum_lang`, `monat`, `zeilen`, `absaetze` (Beschreibung in der README von rent-letters). In englischen Schreiben schreiben sie englisch: `\euro{}1,234.56`, `1 March 2027`.

Ansprache: `an("Ihre", "deine", "eure")` wählt den Text zur Ansprache des Schreibens, hier `<< an("Ihre", "deine", "eure") >> Vorauszahlung`. Eine eigene Vorlage ohne `an(…)` bleibt beim „Sie“, darauf weist das Programm beim Erzeugen eines persönlichen Schreibens hin. Die Texte zu Nachzahlung und Guthaben stehen je Ansprache in den Einstellungen der Abrechnung. Die Steuerbescheinigung duzt niemanden, sie geht ans Finanzamt.

Variablen (Beträge in Cent, Mengen in Hundertsteln, Daten als `JJJJ-MM-TT`):

| Variable | Inhalt |
|---|---|
| `absender.*` | Absender aus rent-letters: `name`, `strasse`, `plz`, `ort`, `telefon`, `email`, `iban`, `bank`, `unterschrift`, `mehrere` |
| `briefe` | Liste der Schreiben, in `rahmen.tex` je eines als `brief` |
| `brief.sprache` | `de` oder `en` |
| `brief.ansprache` | `sie`, `du` oder `ihr` (mehrere Mieter) |
| `brief.datum`, `.empfaenger`, `.anrede`, `.gruss`, `.mieter`, `.einheit` | Brief |
| `brief.objekt.name`, `.anschrift` | Objekt |
| `brief.zeitraum.von`, `.bis`, `.tage` | Abrechnungszeitraum |
| `brief.mietzeit.von`, `.bis`, `.tage`, `.anteilig` | Mietzeit darin |
| `brief.posten` | Liste: `name`, `art` (`area`, `units`, `consumption`, `direct`), `schluessel`, `zeitanteilig`, `menge_gesamt`, `menge_anteil`, `mengeneinheit`, `gesamt`, `anteil`, `belege`; bei Unterpositionen `gruppe` (Name der Sammelposition), bei der ersten dazu `gruppe_anfang`, `gruppe_gesamt`, `gruppe_anteil` (für eigene Vorlagen, die mitgelieferten zeigen nur die Unterpositionen) |
| `brief.gruppen` | Namen der Sammelpositionen, deren Unterpositionen im Schreiben stehen, für eigene Vorlagen |
| `posten.belege` | Liste: `text`, `von`, `bis`, `betrag`, `tage`, `tage_gesamt`, `im_zeitraum` |
| `brief.schluessel_arten` | vorkommende Arten, für die Erläuterung |
| `brief.kosten`, `.ergebnis`, `.betrag`, `.nachzahlung`, `.guthaben`, `.zahlung` | Ergebnis; `betrag` ohne Vorzeichen, `zahlung` der Text dazu |
| `brief.vorauszahlungen.betrag`, `.aufstellung`, `.abweichend` | Vorauszahlungen |
| `brief.anpassung.alt`, `.neu`, `.ab`, `.differenz` | neue Vorauszahlung oder leer |
| `brief.hinweis`, `.zusatz`, `.einzelbelege` | Hinweis an alle, Absatz je Mieter, Belege aufführen |
| `brief.co2` | Aufteilung der CO₂-Kosten oder leer: `brennstoff` (`gas`, `oil`), `wohngebaeude`, `beschraenkung` (`none`, `one`, `both`), `emissionen`, `flaeche`, `je_flaeche`, `stufe_von`, `stufe_bis`, `gekuerzt`, `prozent_vermieter`, `prozent_mieter`, `kosten`, `vermieter`, `heizkosten` (Name der Position), `anteil`, `anteil_vermieter`, `anteil_mieter`; für die Tabelle der Kosten `abzug_gesamt` und `abzug` (negativ) |
| `brief.bescheinigung` | Steuerbescheinigung oder leer: `haushaltsnah` und `handwerker`, Listen mit `name`, `gesamt`, `material`, `arbeit`, `anteil`, dazu `haushaltsnah_summe` und `handwerker_summe` |

## Datenbank

Schema `operating_costs`, siehe [migrations/](migrations): Kostenpositionen, ihre Kategorien (`position_categories`, Migration 0004, ersetzt die Spalte `positions.category_id`), Abrechnungsart `positions.billing` (Migration 0005), Sammelpositionen `positions.parent_id` mit Bescheiden `splits` (Migration 0006), Belege, die Aufteilung der Belege von Sammelpositionen `cost_splits` und `cost_shares` (Migration 0009, ersetzt `split_shares`), ignorierte Umsätze, Zähler, Ablesungen, Abrechnungen mit eigenen Mietzeiten und Einzelbeträgen des Leerstands, Schreiben (Eingaben und Daten beim Erzeugen). Migration 0014 ergänzt die Angaben zur Steuerbescheinigung, die CO₂-Aufteilung (`co2_settings`, `statements.co2`) und von Hand vermerkte Zahlungen (`letters.settled_*`). Gelesen wird über die Rollen `properties_reader` (Objekte, Einheiten, Flächen), `rent_check_reader` (Mietverhältnisse, Sollmieten), `rules_reader` (Kategorien), `bank_reader` und `categorization_reader` (Umsätze), `rent_letters_reader` (Absender, frühere Empfänger). Neue Vorauszahlungen schreibt der Service über `rent_check_amounts_writer`, Zähler und Stände aus dem Import einer Abrechnung über `meters_writer` (gelesen über `meters_reader`). Alle Rollen richtet db-init in immobilien-stack ein; fehlt eine, erklärt die Seite, was nicht lesbar ist.

## Konfiguration

| Variable | Standard | Bedeutung |
|---|---|---|
| `DB_PASSWORD` | – | Passwort des Datenbank-Users `operating_costs` |
| `SESSION_SECRET` | – | Prüft das Sitzungs-Cookie des Service [auth](https://github.com/TimSchirrmacher/auth), derselbe Wert wie dort |
| `LATEX_BUILDER_URL` | `http://latex-builder:8080` | Service, der das PDF baut |
| `DATA_DIR` | `/data` | Datenverzeichnis, im Stack ein Verzeichnis unter `/mnt` |
| `DB_HOST`, `DB_PORT`, `DB_NAME` | `postgres`, `5432`, `immobilien` | Datenbank |
| `PORT` | `8080` | Port im Container |

## Neue Version bauen

Gebaut wird mit dem Skript aus [immobilien-stack](https://github.com/TimSchirrmacher/immobilien-stack#neue-version-eines-service-bauen), das Repo muss daneben liegen. Dort steht auch der gemeinsame Code (`common`).

```sh
../immobilien-stack/build.sh operating-costs "Was sich geändert hat"
```

Danach in Portainer den Stack mit „Re-pull image“ aktualisieren; eine feste Version mit `OPERATING_COSTS_TAG`.

## Changelog

### 0.25.1 (2027-01-02)

- Abrechnung als PDF: Bei Sammelpositionen wie den Grundbesitzabgaben stehen nur noch die aufgeteilten Posten in der Tabelle, ohne Zwischenzeile mit der Summe

### 0.25.0 (2027-01-02)

- Abrechnungen und Mails mit „Sie“, „du“ oder „ihr“: Vorgabe aus dem Mietverhältnis, je Schreiben änderbar; bestehende Schreiben bleiben formell
- Texte zu Nachzahlung, Guthaben und Hinweis je Ansprache in den Einstellungen der Abrechnung

### 0.24.0 (2027-01-01)

- Mail mit dem Schreiben vor dem Versand ansehen und ändern, als verschickt gilt es erst nach „Jetzt senden“

### 0.23.0 (2026-12-31)

- Zähler mit eigenem Vertrag des Mieters zählen in der Abrechnung nicht mit

### 0.22.2 (2026-12-30)

- Menü, Gestaltung und gemeinsame Skripte lädt der Browser vom Service frame, ein neuer Menüpunkt braucht dieses Image nicht mehr

### 0.22.1 (2026-12-30)

- Menü Objekte mit Grundrisse

### 0.22.0 (2026-12-29)

- Bescheinigung haushaltsnaher Dienstleistungen und Handwerkerleistungen (§ 35a EStG) als letzte Seite der Schreiben; Einordnung je Kostenposition mit Vorschlag, Arbeitskosten je Beleg oder als Anteil
- Aufteilung der CO₂-Kosten nach dem CO2KostAufG für Objekte mit Gas- oder Ölheizung
- Kosten des Vorjahres und Änderung neben jeder Kostenposition
- Nachzahlungen und Guthaben werden bis zur Zahlung verfolgt, erkannt in den Umsätzen oder von Hand vermerkt, mit Aufgabe 30 Tage nach dem Versand
- Die Kostentabelle im Schreiben passt immer auf die Seite

### 0.21.1 (2026-12-29)

- Nach dem Verkauf eines Objekts gibt es keine neuen Abrechnungszeiträume und Aufgaben mehr, den laufenden rechnet der Käufer ab
- Neuer Menüpunkt „Start“ mit der Startseite

### 0.21.0 (2026-12-29)

- Die Texterkennung von Belegen und Bescheiden liest auch schwarzweiße Scans (CCITT, JBIG2), gedrehte Seiten und Scans aus mehreren Ebenen

### 0.20.1 (2026-12-29)

- Die Anmeldung verlängert sich bei Nutzung; läuft sie ab, bleiben die Eingaben auf der Seite stehen
- Sichtbare Meldung, wenn sich ein Teil der Seite nicht laden oder speichern lässt

### 0.20.0 (2026-12-29)

- Die Abrechnungsfrist (§ 556 Abs. 3 BGB) erscheint unter Aufgaben, auch ohne angelegte Abrechnung
- Schreiben lassen sich als mit der Post verschickt vermerken, einzeln oder für die ganze Abrechnung

### 0.19.10 (2026-12-29)

- Kommt die Mail mit einer Abrechnung als unzustellbar zurück, gilt sie wieder als nicht verschickt. Die Seite nennt Adresse und Grund

### 0.19.9 (2026-12-29)

- Zählerstände wie „123.456“ werden nicht mehr still als 123456 gelesen, der Service fragt nach. Beträge wie „0.125“ oder „1234.567“ gelten nicht mehr als Tausenderpunkt

### 0.19.8 (2026-12-29)

- Beendet ein Bescheid beim Lesen den ganzen Service, wird er nach dem Neustart nur noch einmal versucht und danach mit einem Hinweis liegen gelassen

### 0.19.7 (2026-12-23)

- Buch in der Kopfzeile führt zum passenden Abschnitt der Anleitung

### 0.19.6 (2026-12-23)

- Kategorien mit der Kostenart Abrechnung werden nicht als Kostenposition vorgeschlagen

### 0.19.5 (2026-12-23)

- Zuordnung der Kategorien: Namen und Reihenfolge der Zwecke kommen aus dem Regel-Editor
- Menüpunkt Zwecke

### 0.19.4 (2026-12-23)

- Die Übersicht zählt auch die Zähler aus der Zählerverwaltung, bisher stand dort 0
- Die Bestätigung nach dem Speichern erscheint auch, wenn gleich der nächste Beleg folgt
- Hilfetexte zum Vorschlag der Vorauszahlung und zum Import beschreiben wieder, was der Service rechnet
- Schreiben für ein nur hier angelegtes Mietverhältnis verweisen nicht mehr ins Leere
- Sind die Zahlen einer Rechnung im Betragsfeld zu groß, erscheint eine Meldung statt eines falschen Betrags
- Zu große oder abgebrochene Uploads erklärt die Seite, statt einen internen Fehler zu melden

### 0.19.3 (2026-12-22)

- Menüpunkte Kredite, Prognose und Steuer

### 0.19.2 (2026-12-22)

- Zuordnung der Kategorien zeigt den Zweck „Sonstiges (steuerrelevant)“

### 0.19.1 (2026-12-22)

- Digitale PDFs werden mit ihren Zeilen und Spalten gelesen, dadurch erkennt der Service Bescheide als PDF zuverlässiger

### 0.19.0 (2026-12-22)

- Tabelle cost_parts: wohin jeder Beleg zählt, für andere Services (Rolle operating_costs_reader), etwa die Umsatzdetails

### 0.18.0 (2026-12-22)

- Belege-Seite: Aufgeteilte Kosten zählen bei den Unterpositionen, mit abgedecktem Zeitraum; bei der Sammelposition steht nur noch, was nicht aufgeteilt oder nicht umgelegt ist
- Belege einer Unterposition zeigen ihren Anteil am Beleg der Sammelposition

### 0.17.1 (2026-12-22)

- Belege, die nach einem früheren Bescheid geschätzt waren, folgen dem später hochgeladenen Bescheid ihres Zeitraums; vorhandene stellt der Service beim Start um

### 0.17.0 (2026-12-22)

- Tabellen der Fälligkeiten in Bescheiden: jeder Termin wird eine Rate mit ihren Beträgen, verlesene Ziffern gleicht der Service über die Summen ab
- Listen der Fälligkeiten ohne Aufteilung teilen die Jahresbeträge auf die Raten; „Gilt ab“ folgt dem Jahr der Termine
- Verlesenes „Niederschlagswasser“ gilt nicht mehr als Schmutzwasser

### 0.16.0 (2026-12-22)

- Sammelpositionen werden je Beleg aufgeteilt: Die Seite eines Belegs führt alle Unterpositionen und nur diese mit ihrem Betrag auf
- Belege über dieselbe Summe übernehmen die Aufteilung von selbst, der zeitlich nächste gilt
- Bescheide zeigen eine Zeile je Unterposition und eine Spalte je Rate; Belege über die Summe einer Rate übernehmen sie, andere im Zeitraum werden im Verhältnis aufgeteilt
- Vorhandene Aufteilungen bleiben erhalten (Migration 0009)

### 0.15.0 (2026-12-22)

- Bescheide werden im Hintergrund gelesen: Die Seite erscheint sofort mit Fortschrittsanzeige und lädt sich neu, sobald der Vorschlag da ist

### 0.14.0 (2026-12-22)

- Abrechnung: neue Vorauszahlungen lassen sich nachträglich einzeln oder alle auf einmal in die Eingangskontrolle übernehmen

### 0.13.4 (2026-12-22)

- Interner Umbau: gemeinsamer Code kommt aus immobilien-stack

### 0.13.3 (2026-12-22)

- Neue Vorauszahlung: Die Übernahme in die Eingangskontrolle ist immer vorausgewählt, auch bei importierten Schreiben
- Vorschlag der neuen Vorauszahlung: Nachzahlung immer durch zwölf geteilt, auch bei Mietverhältnissen, die erst im Zeitraum begannen

### 0.13.2 (2026-12-22)

- Auswahlknöpfe und Checkboxen haben eine feste Größe und sind nicht mehr oval

### 0.13.1 (2026-12-22)

- Gesamt-PDF: Schreiben, die vor den Sammelpositionen erzeugt wurden, führen nicht mehr zum Fehler „undefined value“

### 0.13.0 (2026-12-22)

- Teile aus dem Service receipts werden nicht mehr vorgeschlagen, schon gebuchte bleiben; Menüpunkt „Belege“ entfällt

### 0.12.0 (2026-12-19)

- Abrechnung per Mail senden: PDF als Anhang über mail, Empfänger aus dem Mietvertrag, Betreff und Text änderbar; „per Mail verschickt am … an …“ beim Schreiben und in der Mieterliste, Fehler sichtbar

### 0.11.0 (2026-12-19)

- Datum und Monat in Eingabefeldern deutsch (TT.MM.JJJJ, MM/JJJJ) mit eigener Kalenderauswahl statt Browser-Datumsfeld

### 0.10.1 (2026-12-19)

- Ablesungen leiten zur Zählerverwaltung um, wenn sie die Zähler des Objekts führt

### 0.10.0 (2026-12-19)

- Sammelpositionen: Belege laut Bescheid (PDF oder Foto, Texterkennung im Service) auf Unterpositionen aufteilen, mit Prüfseite zum Korrigieren; Schreiben zeigt die Unterpositionen eingerückt unter der Sammelposition

### 0.9.0 (2026-12-18)

- Abrechnungsart je Kostenposition (monatlich bis jährlich) für den Leistungszeitraum übernommener Umsätze, Ketten je Empfänger und Betrag, „Zeiträume neu bestimmen“

### 0.8.0 (2026-12-18)

- Belege aus Umsätzen: Leistungszeitraum nach Buchungsdatum, „Alle übernehmen“, Belege-Seite bleibt im angezeigten Zeitraum

### 0.7.0 (2026-12-18)

- Kategorien zuordnen: Umsatz-Kategorien mit mehreren Kostenpositionen verknüpfen und umgekehrt; Belegvorschläge aus allen zugeordneten Kategorien

### 0.6.2 (2026-12-18)

- Schreiben: Texte mit schmalem Leerzeichen (z. B. aus Word), geschütztem Leerzeichen, unsichtbaren Zeichen oder Minuszeichen brechen das PDF nicht mehr ab

### 0.6.1 (2026-12-18)

- Import einer Abrechnung übernimmt nur Eingaben; kein Abgleich mit erwarteten Ergebnissen mehr (Felder summe und erwartet entfallen)

### 0.6.0 (2026-12-18)

- Ganze Abrechnung importieren und exportieren (JSON), etwa aus der bisherigen Excel-Tabelle mit werkzeuge/excel-abrechnung.py; Vergleich mit dem erwarteten Ergebnis
- Mietzeiten je Abrechnung (tagesgenau oder nur für diese Abrechnung), Einzelbeträge für Leerstand
- Rechnungen bei Belegen zählen genau, abgelesene Stände gehen vor Schätzungen der Zählerverwaltung

### 0.5.0 (2026-12-17)

- Teile aufgeteilter Umsätze als einzelne Belege; Menü: Zählerablesung und Belege

### 0.4.2 (2026-12-17)

- Menü: Rauchmelder unter Objekte, Postfach unter Aufgaben

### 0.4.1 (2026-12-17)

- Header: Schriftzug Immobilien entfernt

### 0.4.0 (2026-12-17)

- Neue Abrechnungen folgen dem Standard-Abrechnungszeitraum des Objekts aus den Stammdaten; Menü: Manuelle Buchungen unter Umsätze

### 0.3.0 (2026-12-17)

- Hat die Zählerverwaltung (/zaehler/) Zähler für ein Objekt, rechnet die Abrechnung mit deren Ständen, auch geschätzten und berechneten; Menü Objekte → Zähler

### 0.2.1 (2026-12-17)

- Menü Objekte mit Untermenü Mietverträge

### 0.2.0 (2026-12-17)

- Englische Abrechnungen: Vorlage abrechnung.en.tex, englische Texte und Vorgaben, Sprache aus dem Mietverhältnis und je Schreiben wählbar

### 0.1.5 (2026-12-17)

- Navigation: Auswertung, Regeln und Kategorien als Untermenü unter Umsätze

### 0.1.4 (2026-12-17)

- Navigation: Manuelle Buchungen nicht mehr in der Leiste, sondern auf der Umsätze-Seite verlinkt

### 0.1.3 (2026-12-17)

- Navigation: Link zu den Aufgaben

### 0.1.2 (2026-12-17)

- Haus-Symbol als Favicon im Browser-Tab

### 0.1.1 (2026-12-17)

- Lange Hinweistexte hinter ?-Icons, die Erklärung erscheint beim Darüberfahren oder Antippen

### 0.1.0 (2026-12-16)

- Erste Version: Kostenpositionen, Belege aus den Umsätzen, Zähler und Ablesungen, Abrechnung mit LaTeX-Schreiben, neue Vorauszahlung in die Eingangskontrolle
