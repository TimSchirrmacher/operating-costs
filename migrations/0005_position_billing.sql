-- Abrechnungsart einer Kostenposition: für welchen Zeitraum eine Zahlung gilt. Bestimmt den
-- Leistungszeitraum von Belegen aus Umsätzen (siehe src/period.rs).
ALTER TABLE operating_costs.positions
    ADD COLUMN billing text NOT NULL DEFAULT 'yearly'
        CHECK (billing IN ('monthly', 'quarterly', 'half_yearly', 'yearly'));
