-- Subscriptions. The table from 0001 was never used: it is recreated with the columns of
-- `dv-core::subscription`. `downloads.subscription_id` stays as it is (always NULL).
DROP TABLE subscriptions;

CREATE TABLE subscriptions (
  id              TEXT PRIMARY KEY,
  url             TEXT NOT NULL UNIQUE,
  title           TEXT,
  request         TEXT NOT NULL,
  subtitles       TEXT,
  output_dir      TEXT,
  check_every_m   INTEGER NOT NULL,
  enabled         INTEGER NOT NULL DEFAULT 1,
  skip_shorts     INTEGER NOT NULL DEFAULT 0,
  skip_live       INTEGER NOT NULL DEFAULT 0,
  download_latest INTEGER NOT NULL DEFAULT 0,
  last_check_at   INTEGER,
  last_error      TEXT,
  queued_total    INTEGER NOT NULL DEFAULT 0,
  created_at      INTEGER NOT NULL
);

CREATE TABLE subscription_items (
  subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
  item_id         TEXT NOT NULL,
  seen_at         INTEGER NOT NULL,
  PRIMARY KEY (subscription_id, item_id)
);
