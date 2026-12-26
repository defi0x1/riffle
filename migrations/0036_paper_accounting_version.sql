-- Version 1 results overstated fees (capital spread over five bins whatever the range, fees
-- gross of the protocol's cut) and froze impermanent loss once a position left its range.
-- They are kept but no longer count: summaries read version 2 onwards only.
ALTER TABLE paper_positions ADD COLUMN accounting_version SMALLINT NOT NULL DEFAULT 1;
ALTER TABLE paper_positions ALTER COLUMN accounting_version SET DEFAULT 2;

-- Nothing ever closed a position, so every pool tried once stayed pinned to the watched set.
UPDATE paper_positions
SET closed_at = now(), close_reason = 'accounting_change'
WHERE closed_at IS NULL;
