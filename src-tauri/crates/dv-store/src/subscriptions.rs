//! Subscriptions repository.

use std::collections::HashSet;

use dv_core::{
    FormatRequest, NewSubscription, Subscription, SubscriptionId, SubtitleRequest, UserError,
};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::{Store, StoreError};

const COLUMNS: &str = "id, url, title, request, subtitles, output_dir, check_every_m, enabled, \
    skip_shorts, skip_live, download_latest, last_check_at, last_error, queued_total, created_at, \
    retry_at, whole_read";

/// How much of a feed a subscription has recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemsKnown {
    /// Only the first items: the feed is a channel, or the subscription is older than the reading
    /// of whole lists.
    First,
    /// The list was read to its end, but the site counted more items: some are hidden, or a page
    /// was lost.
    Incomplete,
    All,
}

impl ItemsKnown {
    fn to_db(self) -> i64 {
        match self {
            Self::First => 0,
            Self::All => 1,
            Self::Incomplete => 2,
        }
    }

    fn from_db(value: i64) -> Result<Self, StoreError> {
        match value {
            0 => Ok(Self::First),
            1 => Ok(Self::All),
            2 => Ok(Self::Incomplete),
            _ => Err(StoreError::Corrupt(format!("whole_read = {value}"))),
        }
    }
}

/// A subscription with the data the UI does not see.
#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionRecord {
    pub subscription: Subscription,
    /// How many already published items to download at the first check
    /// (`NewSubscription::download_latest`).
    pub download_latest: u32,
    /// Next check after a temporary failure, instead of the one given by the interval.
    pub retry_at: Option<i64>,
    pub items_known: ItemsKnown,
}

impl SubscriptionRecord {
    /// `true` if the subscription must be checked at `now_ms` (the rule of
    /// [`Store::due_subscriptions`]).
    #[must_use]
    pub fn is_due(&self, now_ms: i64) -> bool {
        let sub = &self.subscription;
        let interval = i64::from(sub.check_every_m) * 60_000;
        let next = self
            .retry_at
            .or_else(|| sub.last_check_at.map(|last| last.saturating_add(interval)));
        sub.enabled && next.is_none_or(|next| next <= now_ms)
    }
}

impl Store {
    /// Creates a subscription (UUID v7 id). The URL is saved without surrounding whitespace.
    ///
    /// # Errors
    /// `DuplicateSubscription` if the URL is already present.
    pub async fn insert_subscription(
        &self,
        new: &NewSubscription,
        now_ms: i64,
    ) -> Result<SubscriptionRecord, StoreError> {
        let id = SubscriptionId(uuid::Uuid::now_v7().to_string());
        let url = new.url.trim();
        let request = serde_json::to_string(&new.request)?;
        let subtitles = new
            .subtitles
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let result = sqlx::query(
            "INSERT INTO subscriptions (id, url, request, subtitles, output_dir, check_every_m, \
             enabled, skip_shorts, skip_live, download_latest, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?, ?, ?)",
        )
        .bind(&id.0)
        .bind(url)
        .bind(request)
        .bind(subtitles)
        .bind(&new.output_dir)
        .bind(i64::from(new.check_every_m))
        .bind(new.skip_shorts)
        .bind(new.skip_live)
        .bind(i64::from(new.download_latest))
        .bind(now_ms)
        .execute(&self.pool)
        .await;
        match result {
            Ok(_) => {}
            Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
                return Err(StoreError::DuplicateSubscription(url.to_owned()));
            }
            Err(err) => return Err(err.into()),
        }
        self.get_subscription(&id)
            .await?
            .ok_or(StoreError::SubscriptionNotFound(id))
    }

    /// All subscriptions, newest first.
    pub async fn list_subscriptions(&self) -> Result<Vec<Subscription>, StoreError> {
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM subscriptions ORDER BY created_at DESC, id DESC"
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| row_to_record(row).map(|r| r.subscription))
            .collect()
    }

    pub async fn get_subscription(
        &self,
        id: &SubscriptionId,
    ) -> Result<Option<SubscriptionRecord>, StoreError> {
        let row = sqlx::query(&format!("SELECT {COLUMNS} FROM subscriptions WHERE id = ?"))
            .bind(&id.0)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_record).transpose()
    }

    /// Updates the editable fields (request, subtitles, folder, interval, filters, enabled
    /// state). URL, title, check outcome and counters do not change.
    pub async fn update_subscription(
        &self,
        sub: &Subscription,
    ) -> Result<SubscriptionRecord, StoreError> {
        let request = serde_json::to_string(&sub.request)?;
        let subtitles = sub
            .subtitles
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let result = sqlx::query(
            "UPDATE subscriptions SET request = ?, subtitles = ?, output_dir = ?, \
             check_every_m = ?, enabled = ?, skip_shorts = ?, skip_live = ? WHERE id = ?",
        )
        .bind(request)
        .bind(subtitles)
        .bind(&sub.output_dir)
        .bind(i64::from(sub.check_every_m))
        .bind(sub.enabled)
        .bind(sub.skip_shorts)
        .bind(sub.skip_live)
        .bind(&sub.id.0)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::SubscriptionNotFound(sub.id.clone()));
        }
        self.get_subscription(&sub.id)
            .await?
            .ok_or_else(|| StoreError::SubscriptionNotFound(sub.id.clone()))
    }

    /// Deletes the subscription and its seen ids (`ON DELETE CASCADE`).
    pub async fn delete_subscription(&self, id: &SubscriptionId) -> Result<(), StoreError> {
        let result = sqlx::query("DELETE FROM subscriptions WHERE id = ?")
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::SubscriptionNotFound(id.clone()));
        }
        Ok(())
    }

    /// Records the `item_ids` as seen (in one transaction; already known ones stay as they were).
    pub async fn mark_items_seen(
        &self,
        id: &SubscriptionId,
        item_ids: &[String],
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        for item in item_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO subscription_items (subscription_id, item_id, seen_at) \
                 VALUES (?, ?, ?)",
            )
            .bind(&id.0)
            .bind(item)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Among the given `item_ids`, those already recorded as seen.
    pub async fn seen_among(
        &self,
        id: &SubscriptionId,
        item_ids: &[String],
    ) -> Result<HashSet<String>, StoreError> {
        let json = serde_json::to_string(item_ids)?;
        let rows = sqlx::query(
            "SELECT item_id FROM subscription_items WHERE subscription_id = ? \
             AND item_id IN (SELECT value FROM json_each(?))",
        )
        .bind(&id.0)
        .bind(json)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| row.try_get("item_id").map_err(StoreError::from))
            .collect()
    }

    /// Saves the outcome of a check: time and error (`None` = succeeded), `queued_total`
    /// increased by `queued`, title updated only if `title` is known. The next check is at
    /// `retry_at` or, without it, when the interval has elapsed.
    pub async fn record_check(
        &self,
        id: &SubscriptionId,
        now_ms: i64,
        error: Option<&UserError>,
        queued: u32,
        title: Option<&str>,
        retry_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let error = error.map(serde_json::to_string).transpose()?;
        let result = sqlx::query(
            "UPDATE subscriptions SET last_check_at = ?, last_error = ?, retry_at = ?, \
             queued_total = queued_total + ?, title = COALESCE(?, title) WHERE id = ?",
        )
        .bind(now_ms)
        .bind(error)
        .bind(retry_at)
        .bind(i64::from(queued))
        .bind(title)
        .bind(&id.0)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StoreError::SubscriptionNotFound(id.clone()));
        }
        Ok(())
    }

    /// Records how much of the feed is known.
    pub async fn set_items_known(
        &self,
        id: &SubscriptionId,
        known: ItemsKnown,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE subscriptions SET whole_read = ? WHERE id = ?")
            .bind(known.to_db())
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Enabled subscriptions never checked, whose interval has expired at `now_ms` or that must
    /// be checked again after a failure, the most neglected first.
    pub async fn due_subscriptions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<SubscriptionRecord>, StoreError> {
        let rows = sqlx::query(&format!(
            "SELECT {COLUMNS} FROM subscriptions WHERE enabled = 1 AND \
             COALESCE(retry_at, last_check_at + check_every_m * 60000, ?1) <= ?1 \
             ORDER BY COALESCE(last_check_at, 0) ASC, created_at ASC, id ASC"
        ))
        .bind(now_ms)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_record).collect()
    }
}

fn to_u32(row: &SqliteRow, column: &str) -> Result<u32, StoreError> {
    let value: i64 = row.try_get(column)?;
    u32::try_from(value).map_err(|_| StoreError::Corrupt(format!("{column} = {value}")))
}

fn json_column<T: serde::de::DeserializeOwned>(
    row: &SqliteRow,
    column: &str,
) -> Result<Option<T>, StoreError> {
    row.try_get::<Option<String>, _>(column)?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|e| StoreError::Corrupt(format!("{column} = {text} ({e})")))
        })
        .transpose()
}

fn row_to_record(row: &SqliteRow) -> Result<SubscriptionRecord, StoreError> {
    let request: FormatRequest = json_column(row, "request")?
        .ok_or_else(|| StoreError::Corrupt("request missing".to_owned()))?;
    let subtitles: Option<SubtitleRequest> = json_column(row, "subtitles")?;
    Ok(SubscriptionRecord {
        subscription: Subscription {
            id: SubscriptionId(row.try_get("id")?),
            url: row.try_get("url")?,
            title: row.try_get("title")?,
            request,
            subtitles,
            output_dir: row.try_get("output_dir")?,
            check_every_m: to_u32(row, "check_every_m")?,
            enabled: row.try_get("enabled")?,
            skip_shorts: row.try_get("skip_shorts")?,
            skip_live: row.try_get("skip_live")?,
            last_check_at: row.try_get("last_check_at")?,
            last_error: json_column(row, "last_error")?,
            queued_total: to_u32(row, "queued_total")?,
            created_at: row.try_get("created_at")?,
        },
        download_latest: to_u32(row, "download_latest")?,
        retry_at: row.try_get("retry_at")?,
        items_known: ItemsKnown::from_db(row.try_get("whole_read")?)?,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use dv_core::{CodecPreference, Container, ErrorCode};

    use super::*;

    fn new_sub(url: &str) -> NewSubscription {
        NewSubscription {
            url: url.to_owned(),
            request: FormatRequest::Video {
                max_height: Some(1080),
                max_fps: None,
                codec: CodecPreference::Any,
                hdr: false,
                container: Container::Mp4,
            },
            subtitles: None,
            output_dir: Some("C:\\Video".to_owned()),
            check_every_m: 60,
            download_latest: 2,
            skip_shorts: true,
            skip_live: false,
        }
    }

    async fn store() -> Store {
        Store::open_in_memory().await.unwrap()
    }

    fn ids(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[tokio::test]
    async fn insert_get_list_roundtrip() {
        let store = store().await;
        let a = store
            .insert_subscription(&new_sub(" https://y/@a "), 10)
            .await
            .unwrap();
        let b = store
            .insert_subscription(&new_sub("https://y/@b"), 20)
            .await
            .unwrap();
        assert_eq!(a.subscription.url, "https://y/@a");
        assert_eq!(a.download_latest, 2);
        assert!(a.subscription.enabled && a.subscription.skip_shorts);
        assert_eq!(a.subscription.title, None);
        assert_eq!(a.subscription.last_check_at, None);
        assert_eq!(a.subscription.queued_total, 0);
        assert_eq!(a.subscription.created_at, 10);
        assert_eq!(
            store
                .get_subscription(&a.subscription.id)
                .await
                .unwrap()
                .unwrap(),
            a
        );
        let list = store.list_subscriptions().await.unwrap();
        assert_eq!(
            list.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            [b.subscription.id, a.subscription.id]
        );
        assert!(
            store
                .get_subscription(&SubscriptionId("x".to_owned()))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn duplicate_url_is_a_clear_error() {
        let store = store().await;
        store
            .insert_subscription(&new_sub("https://y/@a"), 1)
            .await
            .unwrap();
        let err = store
            .insert_subscription(&new_sub("https://y/@a"), 2)
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::DuplicateSubscription(u) if u == "https://y/@a"));
    }

    #[tokio::test]
    async fn update_changes_only_editable_fields() {
        let store = store().await;
        let rec = store
            .insert_subscription(&new_sub("https://y/@a"), 1)
            .await
            .unwrap();
        let mut sub = rec.subscription.clone();
        sub.url = "https://other".to_owned();
        sub.title = Some("Ignored".to_owned());
        sub.check_every_m = 120;
        sub.enabled = false;
        sub.skip_live = true;
        sub.output_dir = None;
        sub.request = FormatRequest::Audio {
            container: Container::Mp3,
            bitrate_k: Some(192),
        };
        let updated = store.update_subscription(&sub).await.unwrap();
        assert_eq!(updated.subscription.url, "https://y/@a");
        assert_eq!(updated.subscription.title, None);
        assert_eq!(updated.subscription.check_every_m, 120);
        assert!(!updated.subscription.enabled && updated.subscription.skip_live);
        assert_eq!(updated.subscription.output_dir, None);
        assert_eq!(updated.subscription.request, sub.request);
        assert_eq!(updated.download_latest, 2);

        sub.id = SubscriptionId("missing".to_owned());
        assert!(matches!(
            store.update_subscription(&sub).await,
            Err(StoreError::SubscriptionNotFound(_))
        ));
    }

    #[tokio::test]
    async fn seen_items_and_delete_cascade() {
        let store = store().await;
        let a = store
            .insert_subscription(&new_sub("https://y/@a"), 1)
            .await
            .unwrap()
            .subscription
            .id;
        let b = store
            .insert_subscription(&new_sub("https://y/@b"), 1)
            .await
            .unwrap()
            .subscription
            .id;
        store
            .mark_items_seen(&a, &ids(&["1", "2", "2"]), 5)
            .await
            .unwrap();
        store
            .mark_items_seen(&a, &ids(&["2", "3"]), 6)
            .await
            .unwrap();
        store.mark_items_seen(&b, &ids(&["9"]), 6).await.unwrap();

        let seen = store
            .seen_among(&a, &ids(&["1", "3", "4", "9"]))
            .await
            .unwrap();
        assert_eq!(seen, ["1", "3"].map(str::to_owned).into_iter().collect());
        assert!(store.seen_among(&a, &[]).await.unwrap().is_empty());

        store.delete_subscription(&a).await.unwrap();
        assert!(store.get_subscription(&a).await.unwrap().is_none());
        assert!(store.seen_among(&a, &ids(&["1"])).await.unwrap().is_empty());
        assert_eq!(store.seen_among(&b, &ids(&["9"])).await.unwrap().len(), 1);
        assert!(matches!(
            store.delete_subscription(&a).await,
            Err(StoreError::SubscriptionNotFound(_))
        ));
    }

    #[tokio::test]
    async fn record_check_accumulates_and_keeps_title() {
        let store = store().await;
        let id = store
            .insert_subscription(&new_sub("https://y/@a"), 1)
            .await
            .unwrap()
            .subscription
            .id;
        store
            .record_check(&id, 100, None, 3, Some("Channel"), None)
            .await
            .unwrap();
        let err = UserError {
            code: ErrorCode::Network,
            message: "Network".to_owned(),
            detail: Some("detail".to_owned()),
        };
        store
            .record_check(&id, 200, Some(&err), 0, None, None)
            .await
            .unwrap();
        let sub = store
            .get_subscription(&id)
            .await
            .unwrap()
            .unwrap()
            .subscription;
        assert_eq!(sub.title.as_deref(), Some("Channel"));
        assert_eq!(sub.last_check_at, Some(200));
        assert_eq!(sub.last_error, Some(err));
        assert_eq!(sub.queued_total, 3);

        store
            .record_check(&id, 300, None, 2, None, None)
            .await
            .unwrap();
        let sub = store
            .get_subscription(&id)
            .await
            .unwrap()
            .unwrap()
            .subscription;
        assert_eq!(sub.last_error, None);
        assert_eq!(sub.queued_total, 5);
    }

    #[tokio::test]
    async fn due_subscriptions_follow_interval_and_enabled() {
        let store = store().await;
        let minute = 60_000;
        let never = store
            .insert_subscription(&new_sub("https://y/@never"), 1)
            .await
            .unwrap()
            .subscription
            .id;
        let fresh = store
            .insert_subscription(&new_sub("https://y/@fresh"), 2)
            .await
            .unwrap()
            .subscription
            .id;
        let expired = store
            .insert_subscription(&new_sub("https://y/@expired"), 3)
            .await
            .unwrap()
            .subscription
            .id;
        let off = store
            .insert_subscription(&new_sub("https://y/@off"), 4)
            .await
            .unwrap();
        let now = 1_000 * minute;
        store
            .record_check(&fresh, now - 59 * minute, None, 0, None, None)
            .await
            .unwrap();
        store
            .record_check(&expired, now - 60 * minute, None, 0, None, None)
            .await
            .unwrap();
        let mut sub = off.subscription;
        sub.enabled = false;
        store.update_subscription(&sub).await.unwrap();

        let due: Vec<_> = store
            .due_subscriptions(now)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.subscription.id)
            .collect();
        assert_eq!(due, [never, expired]);
    }
}
