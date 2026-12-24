-- When a mint's largest holders were last looked up, successful or not. top1_share and
-- top10_share stay NULL until a lookup succeeds, which the risk gate reports as unavailable.
ALTER TABLE tokens ADD COLUMN holders_checked_at TIMESTAMPTZ;
