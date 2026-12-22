-- Die Aufteilung gehört zum Beleg, nicht mehr zur Sammelposition: je Beleg die Beträge der
-- Unterpositionen. Ein Beleg ohne eigene Aufteilung übernimmt die eines Belegs oder einer Rate
-- aus einem Bescheid über dieselbe Summe (src/split.rs).
CREATE TABLE operating_costs.cost_splits (
    cost_id  integer PRIMARY KEY REFERENCES operating_costs.costs (id) ON DELETE CASCADE,
    -- Bescheid, aus dem die Beträge stammen; keiner: von Hand eingetragen
    split_id integer REFERENCES operating_costs.splits (id) ON DELETE SET NULL,
    -- Summe, für die die Beträge gelten. Ändert sich der Betrag des Belegs, passen sie nicht mehr.
    amount   numeric NOT NULL
);
CREATE INDEX ON operating_costs.cost_splits (split_id);

-- Was zur Summe des Belegs fehlt, wird nicht umgelegt.
CREATE TABLE operating_costs.cost_shares (
    cost_id     integer NOT NULL REFERENCES operating_costs.cost_splits (cost_id) ON DELETE CASCADE,
    position_id integer NOT NULL REFERENCES operating_costs.positions (id) ON DELETE CASCADE,
    amount      numeric NOT NULL,
    PRIMARY KEY (cost_id, position_id)
);
CREATE INDEX ON operating_costs.cost_shares (position_id);

-- Inhalt eines Bescheids: die Raten (Fälligkeit und Summe) und je Komponente ihr Betrag je Rate
-- in Cent. Ohne Raten eine Spalte mit dem Jahresbetrag.
--   {"columns": [{"due": "2025-02-15", "total": 63417}],
--    "rows": [{"label": "Grundsteuer B", "amounts": [21893], "target": "p12" | "neu:…" | ""}]}
-- Ersetzt splits.draft und split_shares, die ungenutzt stehen bleiben. confirmed: geprüft und
-- gespeichert, vorher zählt der Bescheid nicht.
ALTER TABLE operating_costs.splits
    ADD COLUMN reading   jsonb NOT NULL DEFAULT '{}',
    ADD COLUMN confirmed boolean NOT NULL DEFAULT false;

UPDATE operating_costs.splits s SET
    confirmed = true,
    reading = jsonb_build_object(
        'columns', jsonb_build_array(jsonb_build_object(
            'due', NULL, 'total', round(coalesce(s.total, x.sum) * 100)::bigint)),
        'rows', x.rows)
FROM (SELECT split_id, sum(amount) AS sum,
             jsonb_agg(jsonb_build_object(
                 'label', label,
                 'amounts', jsonb_build_array(round(amount * 100)::bigint),
                 'target', coalesce('p' || position_id, '')) ORDER BY sort) AS rows
      FROM operating_costs.split_shares GROUP BY split_id) x
WHERE x.split_id = s.id AND s.draft IS NULL;

-- Entwürfe liest der Service beim Start noch einmal
UPDATE operating_costs.splits SET scanning = true WHERE draft IS NOT NULL AND file <> '';

-- Vorhandene Belege behalten ihre Aufteilung: im Verhältnis der Beträge des Bescheids, der im
-- Leistungszeitraum galt, bei mehreren nach Tagen.
WITH notice AS (
    SELECT s.id, s.position_id, s.valid_from, t.total,
           row_number() OVER w = 1 AS is_first,
           lead(s.valid_from) OVER w AS next_from
    FROM operating_costs.splits s
    JOIN (SELECT split_id, sum(amount) AS total FROM operating_costs.split_shares
          GROUP BY split_id HAVING sum(amount) > 0) t ON t.split_id = s.id
    WHERE s.draft IS NULL
    WINDOW w AS (PARTITION BY s.position_id ORDER BY s.valid_from, s.id)
), segment AS (
    SELECT c.id AS cost_id, c.position_id, c.amount, n.id AS split_id, n.total,
           least(c.service_to, n.next_from - 1)
               - CASE WHEN n.is_first THEN c.service_from
                      ELSE greatest(c.service_from, n.valid_from) END + 1 AS days,
           c.service_to - c.service_from + 1 AS all_days
    FROM operating_costs.costs c
    JOIN notice n ON n.position_id = c.position_id
    WHERE EXISTS (SELECT FROM operating_costs.positions p WHERE p.parent_id = c.position_id)
), heads AS (
    INSERT INTO operating_costs.cost_splits (cost_id, split_id, amount)
    SELECT DISTINCT ON (cost_id) cost_id, split_id, amount
    FROM segment WHERE days > 0
    ORDER BY cost_id, days DESC, split_id
)
INSERT INTO operating_costs.cost_shares (cost_id, position_id, amount)
SELECT g.cost_id, x.position_id,
       round(sum(g.amount * g.days * x.amount / (g.all_days * g.total)), 8)
FROM segment g
JOIN operating_costs.split_shares x ON x.split_id = g.split_id
JOIN operating_costs.positions p ON p.id = x.position_id AND p.parent_id = g.position_id
WHERE g.days > 0
GROUP BY g.cost_id, x.position_id;
