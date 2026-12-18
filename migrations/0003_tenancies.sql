-- Mietzeiten einer Abrechnung, die von der Eingangskontrolle abweichen. Mit contract_id gilt
-- für dieses Mietverhältnis in der Abrechnung eine andere Mietzeit, etwa ein Einzug am 15.
-- oder Monate vor dem Beginn der Eingangskontrolle. Ohne contract_id ist es ein Mietverhältnis
-- nur dieser Abrechnung, z. B. eines, das vor dem Kauf des Objekts endete; sein Schreiben führt
-- contract_id = -id.
CREATE TABLE operating_costs.tenancies (
    id           integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    statement_id integer NOT NULL REFERENCES operating_costs.statements (id) ON DELETE CASCADE,
    contract_id  integer CHECK (contract_id > 0),
    unit_id      integer NOT NULL,
    tenant       text NOT NULL DEFAULT '',
    start_date   date NOT NULL,
    end_date     date CHECK (end_date >= start_date),
    language     text NOT NULL DEFAULT 'de' CHECK (language IN ('de', 'en')),
    UNIQUE (statement_id, contract_id)
);

-- Einzelbeträge des Leerstands, etwa der Anteil leerer Wohnungen laut Heizkostenabrechnung:
-- {"<Einheit>/<erster Tag JJJJ-MM-TT>": {"<Position>": "41,29"}}
ALTER TABLE operating_costs.statements ADD COLUMN vacancy_direct jsonb NOT NULL DEFAULT '{}';
