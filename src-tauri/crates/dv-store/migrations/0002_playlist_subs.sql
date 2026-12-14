-- Requested subtitles (JSON of SubtitleRequest) and position inside a playlist.
ALTER TABLE downloads ADD COLUMN subtitles TEXT;
ALTER TABLE downloads ADD COLUMN playlist_title TEXT;
ALTER TABLE downloads ADD COLUMN playlist_index INTEGER;
ALTER TABLE downloads ADD COLUMN playlist_count INTEGER;
