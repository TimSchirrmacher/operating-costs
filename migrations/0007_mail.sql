-- Versand per Mail über den Service mail: letzter Versand, abgeglichen aus mail.messages
-- (Verweis 'letter:<id>')
ALTER TABLE operating_costs.letters
    ADD COLUMN mailed_at timestamptz,
    ADD COLUMN mailed_to text NOT NULL DEFAULT '';
