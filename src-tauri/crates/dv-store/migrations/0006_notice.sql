-- What the user should know about a completed download (e.g. a video without sound).
ALTER TABLE downloads ADD COLUMN notice TEXT;
