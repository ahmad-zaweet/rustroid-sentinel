-- One row per weekly report that reached Discord, so a retried job does not
-- post the same period twice.
--
-- Retention: kept for good. It grows by about 52 rows a year.
CREATE TABLE IF NOT EXISTS sent_reports (
    period_start_date DATE NOT NULL,
    period_end_date DATE NOT NULL,
    sent_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (period_start_date, period_end_date)
);
