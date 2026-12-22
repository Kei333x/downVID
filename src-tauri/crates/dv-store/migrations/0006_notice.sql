-- What the user should know about a completed download (e.g. a video without sound).
ALTER TABLE downloads ADD COLUMN notice TEXT;
-- 1 after a manual retry: look again in the page for the video of `media_url`, which may have
-- expired. The old address and title stay, in case the page does not give it again.
ALTER TABLE downloads ADD COLUMN search_again INTEGER NOT NULL DEFAULT 0;
