-- Steuerbescheinigung für die Mieter (§ 35a EStG): Art je Kostenposition, leer = noch nicht
-- eingeordnet. labor_percent ist der Anteil der Arbeitskosten an den Belegen, leer = haushaltsnahe
-- Dienstleistung ganz, Handwerkerleistung nur, was bei den Belegen steht.
ALTER TABLE operating_costs.positions
    ADD COLUMN labor_kind    text CHECK (labor_kind IN ('none', 'household', 'craft')),
    ADD COLUMN labor_percent numeric(5, 2) CHECK (labor_percent BETWEEN 0 AND 100);
-- Arbeitskosten laut Rechnung
ALTER TABLE operating_costs.costs ADD COLUMN labor numeric(12, 2);

-- Objekte, in denen über Gas oder Öl abgerechnet wird: Die CO₂-Kosten teilen sich Vermieter und
-- Mieter (CO2KostAufG)
CREATE TABLE operating_costs.co2_settings (
    -- properties.properties.id
    property_id integer PRIMARY KEY,
    fuel        text NOT NULL CHECK (fuel IN ('gas', 'oil')),
    -- Wohngebäude: Stufenmodell, sonst je zur Hälfte
    residential boolean NOT NULL DEFAULT true,
    -- Vorgaben wie Denkmalschutz stehen einer Verbesserung entgegen (§ 9): keine, für Gebäude oder
    -- Heizung, für beide
    restriction text NOT NULL DEFAULT 'none' CHECK (restriction IN ('none', 'one', 'both')),
    -- Heizkosten: Der Anteil daran ist der Anteil an den CO₂-Kosten
    position_id integer REFERENCES operating_costs.positions (id) ON DELETE SET NULL
);
-- Eingaben zu den CO₂-Kosten des Zeitraums wie im Formular: Stand, Emissionen, Kosten, Fläche
ALTER TABLE operating_costs.statements ADD COLUMN co2 jsonb NOT NULL DEFAULT '{}';

-- Nachzahlung oder Guthaben von Hand erledigt, etwa bar oder mit der Miete verrechnet. Zahlungen
-- aus den Umsätzen findet der Service selbst.
ALTER TABLE operating_costs.letters
    ADD COLUMN settled_on     date,
    ADD COLUMN settled_amount numeric(12, 2) CHECK (settled_amount > 0),
    ADD COLUMN settled_how    text NOT NULL DEFAULT '',
    ADD CHECK ((settled_on IS NULL) = (settled_amount IS NULL));
