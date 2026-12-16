-- Nebenkostenabrechnung. Objekte und Einheiten gehören properties, Mietverhältnisse und
-- Sollmieten rent-check, Kategorien category-rules, Umsätze transaction-sync. Gelesen wird über
-- deren Leserollen, daher ohne Fremdschlüssel dorthin.

-- Kostenpositionen eines Objekts, je eine Zeile der Abrechnung
CREATE TABLE operating_costs.positions (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    property_id integer NOT NULL,
    name        text NOT NULL CHECK (name <> ''),
    -- Umlageschlüssel: Wohnfläche, je Einheit, Verbrauch laut Zähler oder Einzelbetrag je
    -- Mietverhältnis (z. B. Heizkosten laut Heizkostenabrechnung)
    key         text NOT NULL CHECK (key IN ('area', 'units', 'consumption', 'direct')),
    -- Bei Verbrauch: Art der Zähler, z. B. "Wasser", und ihre Einheit
    meter_kind  text NOT NULL DEFAULT '',
    meter_unit  text NOT NULL DEFAULT 'm³',
    -- Betriebskostenart nach § 2 BetrKV
    cost_type   smallint CHECK (cost_type BETWEEN 1 AND 17),
    -- Kategorie aus category-rules, deren Umsätze als Belege vorgeschlagen werden
    category_id integer,
    sort        integer NOT NULL DEFAULT 100,
    note        text NOT NULL DEFAULT '',
    UNIQUE (property_id, name)
);

-- Belege mit Leistungszeitraum. Eine Abrechnung zählt den Teil, der in ihren Zeitraum fällt.
CREATE TABLE operating_costs.costs (
    id             integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    position_id    integer NOT NULL REFERENCES operating_costs.positions (id) ON DELETE CASCADE,
    amount         numeric NOT NULL,
    -- Rechnung, wie sie eingegeben wurde, z. B. "(237 * 2,11 + 156,6) * 1,07"
    formula        text NOT NULL DEFAULT '',
    service_from   date NOT NULL,
    service_to     date NOT NULL CHECK (service_to >= service_from),
    note           text NOT NULL DEFAULT '',
    -- Umsatz aus bank.transactions, aus dem der Beleg übernommen wurde
    transaction_id bigint UNIQUE,
    created_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON operating_costs.costs (position_id, service_from);

-- Umsätze, die nicht mehr als Beleg vorgeschlagen werden sollen
CREATE TABLE operating_costs.ignored_transactions (
    transaction_id bigint PRIMARY KEY,
    created_at     timestamptz NOT NULL DEFAULT now()
);

-- Zähler je Einheit. Ohne Einheit: Hauptzähler des Objekts, nur zur Kontrolle.
CREATE TABLE operating_costs.meters (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    property_id integer NOT NULL,
    unit_id     integer,
    kind        text NOT NULL CHECK (kind <> ''),
    name        text NOT NULL DEFAULT '',
    number      text NOT NULL DEFAULT '',
    installed   date,
    removed     date CHECK (removed >= installed),
    note        text NOT NULL DEFAULT ''
);
CREATE INDEX ON operating_costs.meters (property_id);

CREATE TABLE operating_costs.readings (
    meter_id integer NOT NULL REFERENCES operating_costs.meters (id) ON DELETE CASCADE,
    -- Stand am Ende dieses Tages
    read_on  date NOT NULL,
    value    numeric NOT NULL CHECK (value >= 0),
    PRIMARY KEY (meter_id, read_on)
);

-- Abrechnung eines Objekts für einen Zeitraum
CREATE TABLE operating_costs.statements (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    property_id integer NOT NULL,
    period_from date NOT NULL CHECK (period_from = date_trunc('month', period_from)),
    period_to   date NOT NULL CHECK (period_to >= period_from),
    letter_date date NOT NULL,
    -- Einheiten aus properties, die an der Abrechnung teilnehmen
    unit_ids    integer[] NOT NULL DEFAULT '{}',
    -- Texte und Einstellungen, wie im Formular eingegeben
    settings    jsonb NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (property_id, period_from)
);

-- Abrechnung eines Mietverhältnisses mit ihrem Schreiben
CREATE TABLE operating_costs.letters (
    id                  integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    statement_id        integer NOT NULL REFERENCES operating_costs.statements (id) ON DELETE CASCADE,
    contract_id         integer NOT NULL,
    -- Eingaben wie im Formular: Empfänger, Anrede, Einzelbeträge, Anpassung
    inputs              jsonb NOT NULL DEFAULT '{}',
    -- Stand beim Erzeugen: Daten der Vorlage, Ergebnis und Datei
    context             jsonb,
    tenant              text NOT NULL DEFAULT '',
    unit                text NOT NULL DEFAULT '',
    costs               numeric,
    prepayments         numeric,
    balance             numeric,
    new_prepayment      numeric,
    new_prepayment_from date,
    file                text NOT NULL DEFAULT '',
    generated_at        timestamptz,
    -- Neue Vorauszahlung in der Eingangskontrolle eingetragen
    recorded            boolean NOT NULL DEFAULT false,
    UNIQUE (statement_id, contract_id)
);
