-- Address of the video found in the page: for sites yt-dlp does not support the queue
-- downloads this instead of `url`, which stays the page link shown to the user.
ALTER TABLE downloads ADD COLUMN media_url TEXT;
