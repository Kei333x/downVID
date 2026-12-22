//! What a normal exit of the app interrupted, for the next start.

use dv_core::DownloadId;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{Store, StoreError};

/// Setting that holds the [`Interrupted`] downloads of the last exit.
const KEY: &str = "queue.interrupted";

/// Downloads that the exit of the app stopped, not the user.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interrupted {
    /// Running: the exit paused them.
    pub running: Vec<DownloadId>,
    /// Failed and waiting for an automatic retry.
    pub retries: Vec<DownloadId>,
}

impl Interrupted {
    pub fn is_empty(&self) -> bool {
        self.running.is_empty() && self.retries.is_empty()
    }
}

impl Store {
    pub async fn save_interrupted(&self, interrupted: &Interrupted) -> Result<(), StoreError> {
        self.set_setting(KEY, interrupted).await
    }

    /// Reads and forgets the downloads interrupted by the last exit. With `resume`, those that are
    /// still as the exit left them go back in the queue, with the failures counted so far. One
    /// transaction: if anything fails, the next start finds the list again.
    pub async fn take_interrupted(&self, resume: bool) -> Result<Interrupted, StoreError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query("DELETE FROM settings WHERE key = ? RETURNING value")
            .bind(KEY)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(row) = row else {
            return Ok(Interrupted::default());
        };
        let text: String = row.try_get("value")?;
        let interrupted: Interrupted = match serde_json::from_str(&text) {
            Ok(interrupted) => interrupted,
            Err(err) => {
                // It would be unreadable at every start.
                tx.commit().await?;
                return Err(err.into());
            }
        };
        if resume {
            for (status, ids) in [
                ("paused", &interrupted.running),
                ("error", &interrupted.retries),
            ] {
                sqlx::query(
                    "UPDATE downloads SET status = 'queued', finished_at = NULL, \
                     speed_bps = NULL, eta_s = NULL, error_code = NULL, error_message = NULL, \
                     error_detail = NULL \
                     WHERE status = ? AND id IN (SELECT value FROM json_each(?))",
                )
                .bind(status)
                .bind(serde_json::to_string(ids)?)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(interrupted)
    }
}
