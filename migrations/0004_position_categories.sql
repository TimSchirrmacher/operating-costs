-- Kategorien aus category-rules je Kostenposition, deren Umsätze als Belege vorgeschlagen
-- werden. Eine Position kann mehrere Kategorien haben (z. B. zwei Versicherer), eine Kategorie
-- mehrere Positionen (z. B. Grundbesitzabgaben für Grundsteuer und Straßenreinigung).
CREATE TABLE operating_costs.position_categories (
    position_id integer NOT NULL REFERENCES operating_costs.positions (id) ON DELETE CASCADE,
    category_id integer NOT NULL,
    PRIMARY KEY (position_id, category_id)
);
CREATE INDEX ON operating_costs.position_categories (category_id);

INSERT INTO operating_costs.position_categories (position_id, category_id)
SELECT id, category_id FROM operating_costs.positions WHERE category_id IS NOT NULL;

ALTER TABLE operating_costs.positions DROP COLUMN category_id;
