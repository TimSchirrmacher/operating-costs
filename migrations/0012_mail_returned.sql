-- Eine Mail mit dem Schreiben kam als unzustellbar zurück: seit wann. mailed_at ist dann wieder
-- leer, bis das Schreiben erneut verschickt ist. tasks öffnet damit die Aufgabe wieder.
ALTER TABLE operating_costs.letters ADD COLUMN mail_returned_at timestamptz;
