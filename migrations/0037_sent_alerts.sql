-- Alerts the bot already pushed, so a restart neither repeats nor loses one. A signal alert is
-- keyed on the signal's id and a range alert on its position; the latter is deleted once the
-- position is back in range, which re-arms it.
CREATE TABLE sent_alerts (
    chat_id      BIGINT NOT NULL,
    alert_key    TEXT NOT NULL,
    sent_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (chat_id, alert_key)
);
