-- Wohin jeder Beleg zählt, für andere Services: je Beleg eine Zeile mit seiner Position, bei
-- Belegen einer Sammelposition eine je Unterposition. Die Anteile rechnet der Service nach den
-- Regeln in src/split.rs aus (auch von Belegen über dieselbe Summe übernommene) und legt sie
-- beim Start und nach jeder Änderung hier ab. Die Teile ergeben immer den Betrag des Belegs.
CREATE TABLE operating_costs.cost_parts (
    cost_id     integer NOT NULL REFERENCES operating_costs.costs (id) ON DELETE CASCADE,
    -- Leer: wird nicht umgelegt. Die Sammelposition selbst: noch nicht aufgeteilt.
    position_id integer REFERENCES operating_costs.positions (id) ON DELETE CASCADE,
    amount      numeric NOT NULL,
    UNIQUE NULLS NOT DISTINCT (cost_id, position_id)
);
CREATE INDEX ON operating_costs.cost_parts (position_id);
