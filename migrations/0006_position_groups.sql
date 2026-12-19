-- Unterpositionen: Eine Sammelposition (z. B. Grundbesitzabgaben) hat die Belege, sie werden
-- laut Bescheid auf ihre Unterpositionen (Grundsteuer, Abfall, Straßenreinigung …) aufgeteilt.
-- Nur eine Ebene: eine Unterposition hat selbst keine Unterpositionen.
ALTER TABLE operating_costs.positions
    ADD COLUMN parent_id integer REFERENCES operating_costs.positions (id) ON DELETE SET NULL
        CHECK (parent_id <> id);

-- Bescheide einer Sammelposition. Ein Bescheid gilt ab valid_from bis zum nächsten Bescheid
-- derselben Position; vor dem ersten gilt der erste. valid_to ist nur die Angabe im Bescheid.
CREATE TABLE operating_costs.splits (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    position_id integer NOT NULL REFERENCES operating_costs.positions (id) ON DELETE CASCADE,
    title       text NOT NULL DEFAULT '',
    valid_from  date NOT NULL,
    valid_to    date CHECK (valid_to >= valid_from),
    -- Gesamtbetrag laut Bescheid, zur Kontrolle der Komponenten
    total       numeric,
    -- Hochgeladene Datei und Vorschaubild unter bescheide/ im Datenverzeichnis
    file        text NOT NULL DEFAULT '',
    file_name   text NOT NULL DEFAULT '',
    preview     text NOT NULL DEFAULT '',
    -- Gelesener Text (Texterkennung oder Text der PDF), zur Kontrolle
    recognized  text NOT NULL DEFAULT '',
    -- Noch nicht bestätigter Vorschlag aus der Texterkennung:
    -- [{"label": "Grundsteuer B", "amount": "362,15", "target": "p12" | "neu:Grundsteuer" | ""}].
    -- Ein Entwurf zählt in keiner Abrechnung.
    draft       jsonb,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON operating_costs.splits (position_id, valid_from);

-- Komponenten eines Bescheids. Ohne Unterposition wird der Anteil nicht umgelegt.
CREATE TABLE operating_costs.split_shares (
    split_id    integer NOT NULL REFERENCES operating_costs.splits (id) ON DELETE CASCADE,
    sort        smallint NOT NULL,
    label       text NOT NULL DEFAULT '',
    amount      numeric NOT NULL CHECK (amount >= 0),
    position_id integer REFERENCES operating_costs.positions (id) ON DELETE SET NULL,
    PRIMARY KEY (split_id, sort)
);
