-- Begonnene Versuche, einen Bescheid zu lesen. Beendet eine Datei den ganzen Service, wird sie
-- nach dem Neustart nur noch einmal versucht.
ALTER TABLE operating_costs.splits ADD COLUMN scan_attempts smallint NOT NULL DEFAULT 0;
