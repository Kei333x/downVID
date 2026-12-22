-- `retry_at`: when to check again after a temporary failure, before the interval has elapsed.
-- `whole_read`: the feed has been read from start to end at least once. Existing subscriptions
-- know only the first 15 items: their first whole read must not queue all the others.
ALTER TABLE subscriptions ADD COLUMN retry_at INTEGER;
ALTER TABLE subscriptions ADD COLUMN whole_read INTEGER NOT NULL DEFAULT 0;
