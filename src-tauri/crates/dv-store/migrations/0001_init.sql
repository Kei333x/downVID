-- Initial schema. `request` holds the JSON of FormatRequest instead of separate
-- kind/format_spec/container columns; `error_detail` is an extra column.
CREATE TABLE playlists (
  id TEXT PRIMARY KEY, url TEXT NOT NULL, title TEXT, uploader TEXT,
  entry_count INTEGER, created_at INTEGER NOT NULL
);

CREATE TABLE presets (
  id TEXT PRIMARY KEY, name TEXT NOT NULL,
  kind TEXT NOT NULL, container TEXT NOT NULL,
  max_height INTEGER, fps_max INTEGER, prefer_codec TEXT,
  hdr INTEGER NOT NULL DEFAULT 0,
  audio_bitrate_k INTEGER, subs_langs TEXT, subs_mode TEXT,
  embed_thumbnail INTEGER NOT NULL DEFAULT 1,
  embed_metadata INTEGER NOT NULL DEFAULT 1,
  embed_chapters INTEGER NOT NULL DEFAULT 1,
  output_dir TEXT, filename_template TEXT
);

CREATE TABLE subscriptions (
  id            TEXT PRIMARY KEY,
  url           TEXT NOT NULL UNIQUE,
  title         TEXT,
  preset_id     TEXT REFERENCES presets(id),
  check_every_m INTEGER NOT NULL DEFAULT 60,
  last_check_at INTEGER,
  enabled       INTEGER NOT NULL DEFAULT 1,
  archive_path  TEXT NOT NULL
);

CREATE TABLE downloads (
  id            TEXT PRIMARY KEY,
  url           TEXT NOT NULL,
  extractor     TEXT,
  media_id      TEXT,
  title         TEXT,
  uploader      TEXT,
  duration_s    REAL,
  thumbnail_url TEXT,
  request       TEXT NOT NULL,
  quality_label TEXT,
  subs_langs    TEXT,
  subs_mode     TEXT,
  output_dir    TEXT NOT NULL,
  output_path   TEXT,
  status        TEXT NOT NULL,
  progress      REAL NOT NULL DEFAULT 0,
  bytes_total   INTEGER,
  bytes_done    INTEGER,
  speed_bps     REAL,
  eta_s         INTEGER,
  error_code    TEXT,
  error_message TEXT,
  error_detail  TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  playlist_id   TEXT REFERENCES playlists(id),
  subscription_id TEXT REFERENCES subscriptions(id),
  priority      INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL,
  started_at    INTEGER,
  finished_at   INTEGER
);
CREATE INDEX ix_downloads_status ON downloads(status, priority DESC, created_at);

CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
