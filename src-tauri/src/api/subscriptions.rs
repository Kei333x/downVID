//! Subscription commands.
//!
//! The signatures are fixed because the UI bindings depend on them; the bodies delegate to `dv-subs`.

use dv_core::subscription::{
    MAX_CHECK_MINUTES, MIN_CHECK_MINUTES, normalize_output_dir, validate_new,
};
use dv_core::{
    ErrorCode, NewSubscription, Subscription, SubscriptionChecked, SubscriptionId, UserError,
};
use dv_store::{Store, StoreError};
use dv_subs::SubsError;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;
use tauri_specta::Event;

use crate::downloads::Downloads;

/// `subs://checked`: result of a subscription check.
#[derive(Debug, Clone, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "subs://checked")]
#[serde(rename_all = "camelCase")]
pub struct SubsChecked {
    pub checked: SubscriptionChecked,
}

fn user_error(code: ErrorCode, message: impl Into<String>, detail: Option<String>) -> UserError {
    UserError {
        code,
        message: message.into(),
        detail,
    }
}

fn store_error(err: &StoreError) -> UserError {
    match err {
        StoreError::DuplicateSubscription(url) => user_error(
            ErrorCode::Unsupported,
            "You are already subscribed to this channel.",
            Some(url.clone()),
        ),
        StoreError::SubscriptionNotFound(id) => user_error(
            ErrorCode::Unknown,
            "Subscription not found: it may have been deleted.",
            Some(id.to_string()),
        ),
        other => {
            log::error!("database error in subscriptions: {other}");
            user_error(
                ErrorCode::Unknown,
                "Could not read or save the subscriptions: try again.",
                Some(other.to_string()),
            )
        }
    }
}

fn subs_error(err: &SubsError) -> UserError {
    match err {
        SubsError::Store(err) => store_error(err),
        SubsError::NotFound(id) => store_error(&StoreError::SubscriptionNotFound(id.clone())),
    }
}

/// All subscriptions, newest first.
#[tauri::command]
#[specta::specta]
pub async fn list_subscriptions(
    state: State<'_, Downloads>,
) -> Result<Vec<Subscription>, UserError> {
    state
        .store
        .list_subscriptions()
        .await
        .map_err(|err| store_error(&err))
}

/// Creates a subscription and runs the first check right away (which reads the channel title).
#[tauri::command]
#[specta::specta]
pub async fn add_subscription(
    state: State<'_, Downloads>,
    mut subscription: NewSubscription,
) -> Result<Subscription, UserError> {
    subscription.output_dir = normalize_output_dir(subscription.output_dir.take());
    let problems = validate_new(&subscription);
    if !problems.is_empty() {
        return Err(user_error(ErrorCode::Unsupported, problems.join(" "), None));
    }
    let record = state
        .store
        .insert_subscription(&subscription, now_ms())
        .await
        .map_err(|err| store_error(&err))?;
    let id = record.subscription.id;
    let checked = first_check(&state, &id).await;
    keep_only_if_checked(&state.store, &id, checked).await
}

/// First check of a new subscription: reads the title and records (or enqueues) the content
/// already published. An unreadable feed is not an error: it ends up in `last_error`.
async fn first_check(state: &Downloads, id: &SubscriptionId) -> Result<Subscription, UserError> {
    state
        .subs
        .checker
        .check_id(id, false)
        .await
        .map_err(|err| subs_error(&err))?;
    let current = state
        .store
        .get_subscription(id)
        .await
        .map_err(|err| store_error(&err))?
        .ok_or_else(|| store_error(&StoreError::SubscriptionNotFound(id.clone())))?;
    // The link is neither a channel nor a playlist.
    match rejected_first_check(&current.subscription) {
        Some(error) => Err(error),
        None => Ok(current.subscription),
    }
}

/// A command that fails must leave nothing behind: a subscription reported as not added would
/// keep downloading, and adding it again would answer that it already exists.
async fn keep_only_if_checked(
    store: &Store,
    id: &SubscriptionId,
    checked: Result<Subscription, UserError>,
) -> Result<Subscription, UserError> {
    if checked.is_err() {
        match store.delete_subscription(id).await {
            // `SubscriptionNotFound`: deleted by the user in the meantime.
            Ok(()) | Err(StoreError::SubscriptionNotFound(_)) => {}
            Err(err) => log::error!("subscription {id} not added but not deleted: {err}"),
        }
    }
    checked
}

/// Changes the quality, folder, interval, filters or enabled state of a subscription.
#[tauri::command]
#[specta::specta]
pub async fn update_subscription(
    state: State<'_, Downloads>,
    mut subscription: Subscription,
) -> Result<Subscription, UserError> {
    subscription.output_dir = normalize_output_dir(subscription.output_dir.take());
    if !(MIN_CHECK_MINUTES..=MAX_CHECK_MINUTES).contains(&subscription.check_every_m) {
        return Err(user_error(
            ErrorCode::Unsupported,
            format!("The interval must be between {MIN_CHECK_MINUTES} minutes and 7 days."),
            None,
        ));
    }
    state
        .store
        .update_subscription(&subscription)
        .await
        .map(|record| record.subscription)
        .map_err(|err| store_error(&err))
}

/// Deletes a subscription (downloads already queued are kept).
#[tauri::command]
#[specta::specta]
pub async fn remove_subscription(
    state: State<'_, Downloads>,
    id: SubscriptionId,
) -> Result<(), UserError> {
    state
        .store
        .delete_subscription(&id)
        .await
        .map_err(|err| store_error(&err))
}

/// Checks a subscription right away; the result arrives with the `subs://checked` event.
#[tauri::command]
#[specta::specta]
pub async fn check_subscription_now(
    state: State<'_, Downloads>,
    id: SubscriptionId,
) -> Result<(), UserError> {
    if state
        .store
        .get_subscription(&id)
        .await
        .map_err(|err| store_error(&err))?
        .is_none()
    {
        return Err(store_error(&StoreError::SubscriptionNotFound(id)));
    }
    state.subs.scheduler.wake(id);
    Ok(())
}

/// The first-check error if it is serious enough to reject the subscription (unsupported link);
/// transient errors (network, login) leave it created, with `last_error` set.
fn rejected_first_check(subscription: &Subscription) -> Option<UserError> {
    subscription
        .last_error
        .clone()
        .filter(|error| error.code == ErrorCode::Unsupported)
}

/// Current Unix time in milliseconds.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test")]
mod tests {
    use dv_core::{Container, FormatRequest};

    use super::*;

    fn sub(last_error: Option<UserError>) -> Subscription {
        Subscription {
            id: SubscriptionId("s".to_owned()),
            url: "https://x/v".to_owned(),
            title: None,
            request: FormatRequest::Audio {
                container: Container::Mp3,
                bitrate_k: None,
            },
            subtitles: None,
            output_dir: None,
            check_every_m: 60,
            enabled: true,
            skip_shorts: false,
            skip_live: false,
            last_check_at: Some(1),
            last_error,
            queued_total: 0,
            created_at: 0,
        }
    }

    #[tokio::test]
    async fn failed_first_check_leaves_no_subscription() {
        let store = Store::open_in_memory().await.unwrap();
        let new = NewSubscription {
            url: "https://videos.example/list".to_owned(),
            request: sub(None).request,
            subtitles: None,
            output_dir: None,
            check_every_m: 60,
            download_latest: 0,
            skip_shorts: false,
            skip_live: false,
        };
        let added = store.insert_subscription(&new, 1).await.unwrap();
        let added = added.subscription;
        let kept = keep_only_if_checked(&store, &added.id, Ok(added.clone())).await;
        assert_eq!(kept.unwrap(), added);
        assert_eq!(store.list_subscriptions().await.unwrap().len(), 1);

        let failure = store_error(&StoreError::Corrupt("x".to_owned()));
        let failed = keep_only_if_checked(&store, &added.id, Err(failure.clone())).await;
        assert_eq!(failed.unwrap_err(), failure);
        assert!(store.list_subscriptions().await.unwrap().is_empty());
    }

    #[test]
    fn only_unsupported_first_check_rejects_the_subscription() {
        let err = |code| UserError {
            code,
            message: "m".to_owned(),
            detail: None,
        };
        assert!(rejected_first_check(&sub(None)).is_none());
        assert!(rejected_first_check(&sub(Some(err(ErrorCode::Network)))).is_none());
        let rejected = rejected_first_check(&sub(Some(err(ErrorCode::Unsupported)))).unwrap();
        assert_eq!(rejected.code, ErrorCode::Unsupported);
    }
}
