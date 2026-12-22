-- Bescheide werden im Hintergrund gelesen. true: läuft noch oder wurde durch einen Neustart
-- unterbrochen, dann beginnt es von vorn
ALTER TABLE operating_costs.splits
    ADD COLUMN scanning boolean NOT NULL DEFAULT false,
    -- Ergebnis des letzten Lesens, steht über dem Vorschlag
    ADD COLUMN scan_note text NOT NULL DEFAULT '';
