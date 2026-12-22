-- `retry_at`: when to check again after a temporary failure, before the interval has elapsed.
-- `whole_read`: how much of the feed is recorded. 0 = only the first items (existing
-- subscriptions: their first whole read must not queue all the others), 1 = all of it,
-- 2 = read to its end, but the site counted more items.
ALTER TABLE subscriptions ADD COLUMN retry_at INTEGER;
ALTER TABLE subscriptions ADD COLUMN whole_read INTEGER NOT NULL DEFAULT 0;
