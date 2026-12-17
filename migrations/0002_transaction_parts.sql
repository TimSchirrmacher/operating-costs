-- Teile aufgeteilter Umsätze (Service receipts, z. B. Grundsteuer und Abfall aus den
-- Grundbesitzabgaben) werden je Teil zum Beleg. transaction_part ist die Nummer des Teils,
-- 0 der ganze Umsatz.
ALTER TABLE operating_costs.costs ADD COLUMN transaction_part smallint NOT NULL DEFAULT 0;
ALTER TABLE operating_costs.costs DROP CONSTRAINT costs_transaction_id_key;
CREATE UNIQUE INDEX costs_transaction_part_key
    ON operating_costs.costs (transaction_id, transaction_part);

ALTER TABLE operating_costs.ignored_transactions ADD COLUMN part smallint NOT NULL DEFAULT 0;
ALTER TABLE operating_costs.ignored_transactions DROP CONSTRAINT ignored_transactions_pkey;
ALTER TABLE operating_costs.ignored_transactions ADD PRIMARY KEY (transaction_id, part);
