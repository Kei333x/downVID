//! `SQLite` persistence through `sqlx`.
//!
//! Runtime queries (not the `query!` macros); timestamps are Unix milliseconds passed in by
//! the caller, the repository never reads the clock.

use std::collections::HashSet;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use dv_core::{
    DownloadFilter, DownloadId, DownloadNotice, DownloadPage, DownloadProgress, DownloadRow,
    DownloadStatus, ErrorCode, FormatRequest, NewDownload, PlaylistRef, SubtitleRequest, UserError,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row, SqlitePool};

mod subscriptions;
#[cfg(test)]
mod tests;

pub use subscriptions::SubscriptionRecord;

/// Persistence layer errors.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("download not found: {0}")]
    NotFound(DownloadId),
    #[error("invalid value in the database: {0}")]
    Corrupt(String),
    /// A download to insert is not valid (no row is written).
    #[error("invalid download: {0}")]
    Invalid(String),
    #[error("subscription not found: {0}")]
    SubscriptionNotFound(dv_core::SubscriptionId),
    /// A subscription with the same URL already exists.
    #[error("already subscribed to this channel: {0}")]
    DuplicateSubscription(String),
}

/// Data known after analyzing a download that was added without analysis.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfoUpdate {
    pub extractor: Option<String>,
    pub media_id: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub duration_s: Option<f64>,
    pub thumbnail_url: Option<String>,
    /// Address of the video found in the page, to download instead of the link; `None` = the
    /// link itself.
    pub media_url: Option<String>,
}

/// Access to the app database. Cheap to clone (shares the pool).
#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
    /// Only for [`Store::open_in_memory`]: a separate connection that keeps the shared
    /// in-memory database alive even if the pool drops its connection (e.g. a query interrupted
    /// by a task `abort`): without it, the new connection would see an empty database.
    _keepalive: Option<SqlitePool>,
}

const SELECT_COLUMNS: &str = "id, url, extractor, media_id, title, uploader, duration_s, \
    thumbnail_url, request, quality_label, output_dir, output_path, status, progress, \
    bytes_total, bytes_done, speed_bps, eta_s, error_code, error_message, error_detail, \
    attempts, priority, created_at, started_at, finished_at, subtitles, playlist_title, \
    playlist_index, playlist_count, notice";

impl Store {
    /// Opens the database (creating the file if missing) and applies the migrations.
    pub async fn open(path: &Path) -> Result<Store, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(5000));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        Self::migrate(pool).await
    }

    /// In-memory database for tests: a single connection that never expires.
    pub async fn open_in_memory() -> Result<Store, StoreError> {
        // Shared in-memory database with a unique name: it lives as long as at least one
        // connection (the `_keepalive` one) stays open.
        let url = format!(
            "sqlite:file:dvstore-{}?mode=memory&cache=shared",
            uuid::Uuid::now_v7().simple()
        );
        let options = SqliteConnectOptions::from_str(&url)?
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(5000));
        let keepalive = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options.clone())
            .await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Store {
            pool,
            _keepalive: Some(keepalive),
        })
    }

    async fn migrate(pool: SqlitePool) -> Result<Store, StoreError> {
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Store {
            pool,
            _keepalive: None,
        })
    }

    /// Closes the pool and waits for the connections to be released.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    pub async fn insert_download(
        &self,
        new: &NewDownload,
        now_ms: i64,
    ) -> Result<DownloadRow, StoreError> {
        let mut rows = self
            .insert_downloads(std::slice::from_ref(new), now_ms)
            .await?;
        rows.pop()
            .ok_or_else(|| StoreError::Corrupt("insert returned no row".to_owned()))
    }

    /// Inserts several downloads in **a single transaction**: if one is invalid nothing is
    /// inserted (a playlist of thousands of items does not make thousands of commits). Rows come
    /// back in the same order as `news`.
    ///
    /// # Errors
    /// `Invalid` if an item has an empty URL or media URL, or a playlist index of 0 (indexes start at 1).
    pub async fn insert_downloads(
        &self,
        news: &[NewDownload],
        now_ms: i64,
    ) -> Result<Vec<DownloadRow>, StoreError> {
        for new in news {
            if new.url.trim().is_empty() {
                return Err(StoreError::Invalid("empty URL".to_owned()));
            }
            if new.media_url.as_ref().is_some_and(|u| u.trim().is_empty()) {
                return Err(StoreError::Invalid("empty media URL".to_owned()));
            }
            if new.playlist.as_ref().is_some_and(|p| p.index == 0) {
                return Err(StoreError::Invalid(
                    "the playlist index starts at 1".to_owned(),
                ));
            }
        }
        let mut tx = self.pool.begin().await?;
        let mut ids = Vec::with_capacity(news.len());
        for new in news {
            let id = DownloadId(uuid::Uuid::now_v7().to_string());
            let request = serde_json::to_string(&new.request)?;
            let subtitles = new
                .subtitles
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            sqlx::query(
                "INSERT INTO downloads (id, url, extractor, media_id, title, uploader, \
                 duration_s, thumbnail_url, request, quality_label, output_dir, status, \
                 priority, created_at, subtitles, playlist_title, playlist_index, \
                 playlist_count, media_url) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'queued', ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id.0)
            .bind(&new.url)
            .bind(&new.extractor)
            .bind(&new.media_id)
            .bind(&new.title)
            .bind(&new.uploader)
            .bind(new.duration_s)
            .bind(&new.thumbnail_url)
            .bind(request)
            .bind(&new.quality_label)
            .bind(&new.output_dir)
            .bind(new.priority)
            .bind(now_ms)
            .bind(subtitles)
            .bind(new.playlist.as_ref().map(|p| p.title.as_str()))
            .bind(new.playlist.as_ref().map(|p| i64::from(p.index)))
            .bind(new.playlist.as_ref().map(|p| i64::from(p.count)))
            .bind(&new.media_url)
            .execute(&mut *tx)
            .await?;
            ids.push(id);
        }
        let mut rows = Vec::with_capacity(ids.len());
        for id in ids {
            let row = sqlx::query(&format!(
                "SELECT {SELECT_COLUMNS} FROM downloads WHERE id = ?"
            ))
            .bind(&id.0)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            rows.push(row_to_download(&row)?);
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn get_download(&self, id: &DownloadId) -> Result<Option<DownloadRow>, StoreError> {
        let row = sqlx::query(&format!(
            "SELECT {SELECT_COLUMNS} FROM downloads WHERE id = ?"
        ))
        .bind(&id.0)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_download).transpose()
    }

    /// Newest first (descending v7 id). `cursor` is the last id of the previous page.
    pub async fn list_downloads(
        &self,
        filter: DownloadFilter,
        cursor: Option<&DownloadId>,
        limit: u32,
    ) -> Result<DownloadPage, StoreError> {
        // Static values from `as_str`, not user input: safe to inline.
        let statuses = filter
            .statuses()
            .iter()
            .map(|s| format!("'{}'", s.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {SELECT_COLUMNS} FROM downloads \
             WHERE status IN ({statuses}) AND (?1 IS NULL OR id < ?1) \
             ORDER BY id DESC LIMIT ?2"
        );
        let rows = sqlx::query(&sql)
            .bind(cursor.map(|c| c.0.as_str()))
            .bind(i64::from(limit) + 1)
            .fetch_all(&self.pool)
            .await?;
        // From the rows read, not from the readable ones: an unreadable row must not end the list.
        let page = &rows[..rows.len().min(limit as usize)];
        let next_cursor = match page.last() {
            Some(last) if rows.len() > page.len() => Some(DownloadId(last.try_get("id")?)),
            _ => None,
        };
        Ok(DownloadPage {
            items: readable_rows(page)?,
            next_cursor,
        })
    }

    /// Queued downloads: highest priority first, then oldest. Unreadable rows do not count
    /// towards `limit`: at the head of the queue they would keep all the others from starting.
    pub async fn next_queued(&self, limit: u32) -> Result<Vec<DownloadRow>, StoreError> {
        /// Rows read at a time once an unreadable one has been found.
        const BATCH: u32 = 100;
        let sql = format!(
            "SELECT {SELECT_COLUMNS} FROM downloads WHERE status = 'queued' \
             AND (?1 IS NULL OR priority < ?1 \
                  OR (priority = ?1 AND (created_at, id) > (?2, ?3))) \
             ORDER BY priority DESC, created_at ASC, id ASC LIMIT ?4"
        );
        let mut items = Vec::new();
        let mut after: Option<(i64, i64, String)> = None;
        let mut batch = limit;
        loop {
            let (priority, created_at, id) = after.as_ref().map_or((None, None, None), |a| {
                (Some(a.0), Some(a.1), Some(a.2.as_str()))
            });
            let rows = sqlx::query(&sql)
                .bind(priority)
                .bind(created_at)
                .bind(id)
                .bind(i64::from(batch))
                .fetch_all(&self.pool)
                .await?;
            items.extend(readable_rows(&rows)?);
            if items.len() >= limit as usize || rows.len() < batch as usize {
                items.truncate(limit as usize);
                return Ok(items);
            }
            let Some(last) = rows.last() else {
                return Ok(items);
            };
            after = Some((
                last.try_get("priority")?,
                last.try_get("created_at")?,
                last.try_get("id")?,
            ));
            batch = limit.max(BATCH);
        }
    }

    /// Pauses all the queued downloads except `skip`, with the same effects as `set_status` on
    /// each one. Returns the ids in the order of the queue.
    pub async fn pause_queued(&self, skip: &[DownloadId]) -> Result<Vec<DownloadId>, StoreError> {
        let rows = sqlx::query(
            "UPDATE downloads SET status = 'paused', error_code = NULL, error_message = NULL, \
             error_detail = NULL \
             WHERE status = 'queued' AND id NOT IN (SELECT value FROM json_each(?)) \
             RETURNING id, priority, created_at",
        )
        .bind(serde_json::to_string(skip)?)
        .fetch_all(&self.pool)
        .await?;
        // `RETURNING` has no order of its own.
        let mut changed = rows
            .iter()
            .map(|row| {
                Ok((
                    std::cmp::Reverse(row.try_get::<i64, _>("priority")?),
                    row.try_get::<i64, _>("created_at")?,
                    DownloadId(row.try_get("id")?),
                ))
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        changed.sort_unstable();
        Ok(changed.into_iter().map(|(_, _, id)| id).collect())
    }

    /// Puts all the paused downloads except `skip` back in the queue, with the same effects as
    /// `reset_attempts` and `set_status` on each one. Returns the ids, oldest first.
    pub async fn resume_paused(&self, skip: &[DownloadId]) -> Result<Vec<DownloadId>, StoreError> {
        let rows = sqlx::query(
            "UPDATE downloads SET status = 'queued', attempts = 0, finished_at = NULL, \
             speed_bps = NULL, eta_s = NULL, error_code = NULL, error_message = NULL, \
             error_detail = NULL \
             WHERE status = 'paused' AND id NOT IN (SELECT value FROM json_each(?)) \
             RETURNING id",
        )
        .bind(serde_json::to_string(skip)?)
        .fetch_all(&self.pool)
        .await?;
        let mut ids = rows
            .iter()
            .map(|row| Ok(DownloadId(row.try_get("id")?)))
            .collect::<Result<Vec<_>, StoreError>>()?;
        ids.sort_unstable();
        Ok(ids)
    }

    pub async fn set_status(
        &self,
        id: &DownloadId,
        status: DownloadStatus,
        error: Option<&UserError>,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let (code, message, detail) = match (status, error) {
            (DownloadStatus::Error, Some(e)) => (
                Some(error_code_to_str(e.code)?),
                Some(e.message.as_str()),
                e.detail.as_deref(),
            ),
            _ => (None, None, None),
        };
        let result = sqlx::query(
            "UPDATE downloads SET \
               status = ?1, \
               started_at = CASE WHEN ?1 = 'downloading' AND started_at IS NULL \
                                 THEN ?2 ELSE started_at END, \
               finished_at = CASE WHEN ?1 IN ('done', 'error', 'canceled') THEN ?2 \
                                  WHEN ?1 = 'queued' THEN NULL \
                                  ELSE finished_at END, \
               error_code = ?3, error_message = ?4, error_detail = ?5, \
               progress = CASE WHEN ?1 = 'done' THEN 1.0 ELSE progress END, \
               notice = CASE WHEN ?1 = 'queued' THEN NULL ELSE notice END, \
               speed_bps = CASE WHEN ?1 = 'queued' THEN NULL ELSE speed_bps END, \
               eta_s = CASE WHEN ?1 = 'queued' THEN NULL ELSE eta_s END \
             WHERE id = ?6",
        )
        .bind(status.as_str())
        .bind(now_ms)
        .bind(code)
        .bind(message)
        .bind(detail)
        .bind(&id.0)
        .execute(&self.pool)
        .await?;
        ensure_found(result.rows_affected(), id)
    }

    /// Records what the user should know about a completed download.
    pub async fn set_notice(
        &self,
        id: &DownloadId,
        notice: DownloadNotice,
    ) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE downloads SET notice = ? WHERE id = ?")
            .bind(notice.as_str())
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        ensure_found(result.rows_affected(), id)
    }

    pub async fn set_progress(&self, progress: &DownloadProgress) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE downloads SET progress = ?, bytes_done = ?, bytes_total = ?, \
             speed_bps = ?, eta_s = ? WHERE id = ?",
        )
        .bind(progress.progress)
        .bind(progress.bytes_done.map(u64_to_i64))
        .bind(progress.bytes_total.map(u64_to_i64))
        .bind(progress.speed_bps)
        .bind(progress.eta_s.map(u64_to_i64))
        .bind(&progress.id.0)
        .execute(&self.pool)
        .await?;
        ensure_found(result.rows_affected(), &progress.id)
    }

    pub async fn set_media_info(
        &self,
        id: &DownloadId,
        info: &MediaInfoUpdate,
    ) -> Result<(), StoreError> {
        let result = sqlx::query(
            "UPDATE downloads SET extractor = ?, media_id = ?, title = ?, uploader = ?, \
             duration_s = ?, thumbnail_url = ?, media_url = ? WHERE id = ?",
        )
        .bind(&info.extractor)
        .bind(&info.media_id)
        .bind(&info.title)
        .bind(&info.uploader)
        .bind(info.duration_s)
        .bind(&info.thumbnail_url)
        .bind(&info.media_url)
        .bind(&id.0)
        .execute(&self.pool)
        .await?;
        ensure_found(result.rows_affected(), id)
    }

    /// Forgets the video found in the page (and the title, which makes the analysis run again):
    /// a retry looks for it again, because found addresses often expire. Returns `true` if
    /// there was a found video.
    pub async fn forget_found_media(&self, id: &DownloadId) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE downloads SET media_url = NULL, title = NULL              WHERE id = ? AND media_url IS NOT NULL",
        )
        .bind(&id.0)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Address to download for a download: the video found in the page, if any.
    pub async fn media_url(&self, id: &DownloadId) -> Result<Option<String>, StoreError> {
        let row = sqlx::query("SELECT media_url FROM downloads WHERE id = ?")
            .bind(&id.0)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound(id.clone()))?;
        Ok(row.try_get("media_url")?)
    }

    pub async fn set_output_path(&self, id: &DownloadId, path: &str) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE downloads SET output_path = ? WHERE id = ?")
            .bind(path)
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        ensure_found(result.rows_affected(), id)
    }

    pub async fn clear_output_path(&self, id: &DownloadId) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE downloads SET output_path = NULL WHERE id = ?")
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        ensure_found(result.rows_affected(), id)
    }

    /// `true` if a download other than `id` has `path` as its final file (names compared like
    /// Windows does, for ASCII letters).
    pub async fn is_output_of_another(
        &self,
        id: &DownloadId,
        path: &str,
    ) -> Result<bool, StoreError> {
        let row = sqlx::query(
            "SELECT 1 FROM downloads WHERE output_path = ? COLLATE NOCASE AND id <> ? LIMIT 1",
        )
        .bind(path)
        .bind(&id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    /// Among `ids`, those of downloads that may still run: neither completed nor canceled.
    /// Unreadable rows count too.
    pub async fn unfinished_among(
        &self,
        ids: &[DownloadId],
    ) -> Result<HashSet<DownloadId>, StoreError> {
        let rows = sqlx::query(
            "SELECT id FROM downloads WHERE status NOT IN ('done', 'canceled') \
             AND id IN (SELECT value FROM json_each(?))",
        )
        .bind(serde_json::to_string(ids)?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| Ok(DownloadId(row.try_get("id")?)))
            .collect()
    }

    /// Resets the consecutive failures (after a user `retry` or `resume`).
    pub async fn reset_attempts(&self, id: &DownloadId) -> Result<(), StoreError> {
        let result = sqlx::query("UPDATE downloads SET attempts = 0 WHERE id = ?")
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        ensure_found(result.rows_affected(), id)
    }

    /// Increments the attempts and returns the new value.
    pub async fn increment_attempts(&self, id: &DownloadId) -> Result<u32, StoreError> {
        let row = sqlx::query(
            "UPDATE downloads SET attempts = attempts + 1 WHERE id = ? RETURNING attempts",
        )
        .bind(&id.0)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(id.clone()))?;
        let value: i64 = row.try_get("attempts")?;
        u32::try_from(value).map_err(|_| StoreError::Corrupt(format!("attempts = {value}")))
    }

    /// `true` if the row existed.
    pub async fn delete_download(&self, id: &DownloadId) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM downloads WHERE id = ?")
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// After a restart, jobs left running go back to the queue (`resume`) or to paused.
    pub async fn recover_after_restart(&self, resume: bool) -> Result<u64, StoreError> {
        let target = if resume {
            DownloadStatus::Queued
        } else {
            DownloadStatus::Paused
        };
        let result = sqlx::query(
            "UPDATE downloads SET status = ?, speed_bps = NULL, eta_s = NULL \
             WHERE status IN ('analyzing', 'downloading', 'postprocessing')",
        )
        .bind(target.as_str())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Puts the downloads among `ids` that are still paused back in the queue, like
    /// [`Self::recover_after_restart`] does for those left running.
    pub async fn requeue_paused(&self, ids: &[DownloadId]) -> Result<u64, StoreError> {
        let result = sqlx::query(
            "UPDATE downloads SET status = 'queued', speed_bps = NULL, eta_s = NULL \
             WHERE status = 'paused' AND id IN (SELECT value FROM json_each(?))",
        )
        .bind(serde_json::to_string(ids)?)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Reads a setting and deletes it (also when its value is unreadable).
    pub async fn take_setting<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<T>, StoreError> {
        let row = sqlx::query("DELETE FROM settings WHERE key = ? RETURNING value")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let text: String = row.try_get("value")?;
        Ok(Some(serde_json::from_str(&text)?))
    }

    pub async fn get_setting<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<T>, StoreError> {
        let row = sqlx::query("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => {
                let text: String = row.try_get("value")?;
                Ok(Some(serde_json::from_str(&text)?))
            }
            None => Ok(None),
        }
    }

    pub async fn set_setting<T: Serialize + Sync>(
        &self,
        key: &str,
        value: &T,
    ) -> Result<(), StoreError> {
        let text = serde_json::to_string(value)?;
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(text)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn ensure_found(rows_affected: u64, id: &DownloadId) -> Result<(), StoreError> {
    if rows_affected == 0 {
        Err(StoreError::NotFound(id.clone()))
    } else {
        Ok(())
    }
}

/// `SQLite` values are `i64`: beyond `i64::MAX` it saturates (implausible for bytes and seconds).
fn u64_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn error_code_to_str(code: ErrorCode) -> Result<String, StoreError> {
    match serde_json::to_value(code)? {
        serde_json::Value::String(s) => Ok(s),
        other => Err(StoreError::Corrupt(format!("error code: {other}"))),
    }
}

fn error_code_from_str(value: &str) -> Result<ErrorCode, StoreError> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|_| StoreError::Corrupt(format!("error_code = {value}")))
}

fn opt_u64(row: &SqliteRow, column: &str) -> Result<Option<u64>, StoreError> {
    row.try_get::<Option<i64>, _>(column)?
        .map(|v| u64::try_from(v).map_err(|_| StoreError::Corrupt(format!("{column} = {v}"))))
        .transpose()
}

/// Converts the rows, skipping those with unreadable data (`Corrupt`): a single damaged row
/// must not block the list or the start of downloads. The log gets the id and the column, never
/// the data.
fn readable_rows(rows: &[SqliteRow]) -> Result<Vec<DownloadRow>, StoreError> {
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        match row_to_download(row) {
            Ok(item) => items.push(item),
            Err(StoreError::Corrupt(reason)) => {
                let id: String = row.try_get("id").unwrap_or_default();
                let column = reason.split([' ', '=']).next().unwrap_or_default();
                log::warn!("database row {id} unreadable ({column}): skipped");
            }
            Err(other) => return Err(other),
        }
    }
    Ok(items)
}

fn row_to_download(row: &SqliteRow) -> Result<DownloadRow, StoreError> {
    let status_text: String = row.try_get("status")?;
    let status = DownloadStatus::parse(&status_text)
        .ok_or_else(|| StoreError::Corrupt(format!("status = {status_text}")))?;
    let request_text: String = row.try_get("request")?;
    let request: FormatRequest = serde_json::from_str(&request_text)
        .map_err(|e| StoreError::Corrupt(format!("request = {request_text} ({e})")))?;
    let error = match row.try_get::<Option<String>, _>("error_code")? {
        Some(code) => Some(UserError {
            code: error_code_from_str(&code)?,
            message: row
                .try_get::<Option<String>, _>("error_message")?
                .unwrap_or_default(),
            detail: row.try_get("error_detail")?,
        }),
        None => None,
    };
    let attempts: i64 = row.try_get("attempts")?;
    Ok(DownloadRow {
        id: DownloadId(row.try_get("id")?),
        url: row.try_get("url")?,
        extractor: row.try_get("extractor")?,
        media_id: row.try_get("media_id")?,
        title: row.try_get("title")?,
        uploader: row.try_get("uploader")?,
        duration_s: row.try_get("duration_s")?,
        thumbnail_url: row.try_get("thumbnail_url")?,
        request,
        quality_label: row.try_get("quality_label")?,
        output_dir: row.try_get("output_dir")?,
        output_path: row.try_get("output_path")?,
        status,
        progress: row.try_get("progress")?,
        bytes_total: opt_u64(row, "bytes_total")?,
        bytes_done: opt_u64(row, "bytes_done")?,
        speed_bps: row.try_get("speed_bps")?,
        eta_s: opt_u64(row, "eta_s")?,
        error,
        attempts: u32::try_from(attempts)
            .map_err(|_| StoreError::Corrupt(format!("attempts = {attempts}")))?,
        priority: row.try_get("priority")?,
        created_at: row.try_get("created_at")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        subtitles: subtitles_from_row(row)?,
        playlist: playlist_from_row(row)?,
        // A value written by a newer version is not worth losing the row for.
        notice: row
            .try_get::<Option<String>, _>("notice")?
            .and_then(|text| DownloadNotice::parse(&text)),
    })
}

fn subtitles_from_row(row: &SqliteRow) -> Result<Option<SubtitleRequest>, StoreError> {
    row.try_get::<Option<String>, _>("subtitles")?
        .map(|text| {
            serde_json::from_str(&text)
                .map_err(|e| StoreError::Corrupt(format!("subtitles = {text} ({e})")))
        })
        .transpose()
}

/// The playlist position is valid only with title, index and count together.
fn playlist_from_row(row: &SqliteRow) -> Result<Option<PlaylistRef>, StoreError> {
    let title: Option<String> = row.try_get("playlist_title")?;
    let index = opt_u64(row, "playlist_index")?;
    let count = opt_u64(row, "playlist_count")?;
    let to_u32 = |column: &str, v: u64| {
        u32::try_from(v).map_err(|_| StoreError::Corrupt(format!("{column} = {v}")))
    };
    match (title, index, count) {
        (None, None, None) => Ok(None),
        (Some(title), Some(index), Some(count)) => Ok(Some(PlaylistRef {
            title,
            index: to_u32("playlist_index", index)?,
            count: to_u32("playlist_count", count)?,
        })),
        _ => Err(StoreError::Corrupt("incomplete playlist fields".to_owned())),
    }
}
