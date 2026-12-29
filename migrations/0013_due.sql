-- Verschickt auf anderem Weg als per Mail (Post, Einwurf): der Tag. Zusammen mit mailed_at zeigt
-- das, ob eine Abrechnung beim Mieter ist.
ALTER TABLE operating_costs.letters ADD COLUMN posted_on date;

-- Anstehendes für die Aufgaben (src/due.rs), tasks liest es über operating_costs_reader:
-- statement: Abrechnungsfrist (§ 556 Abs. 3 BGB) je Objekt und Zeitraum, auch ohne Abrechnung
CREATE TABLE operating_costs.due (
    kind          text NOT NULL,
    -- properties.properties.id
    ref_id        integer NOT NULL,
    -- Letzter Tag des Zeitraums, JJJJ-MM-TT, nach einer unzustellbaren Mail mit „/“ und ihrem Tag
    occasion      text NOT NULL,
    title         text NOT NULL,
    note          text NOT NULL DEFAULT '',
    due_date      date,
    links         jsonb NOT NULL DEFAULT '[]',
    repeat_months integer CHECK (repeat_months > 0),
    updated_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, ref_id, occasion)
);
