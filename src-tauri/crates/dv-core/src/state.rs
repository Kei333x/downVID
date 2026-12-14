//! State machine of downloads and the automatic retry policy.
//!
//! ```text
//! queued ─→ analyzing ─→ downloading ─→ postprocessing ─→ done
//!   │  └──────────────────────↑   │            │
//!   │                             ↓            ↓
//!   ├─→ paused ←───────── (pause from analyzing, downloading, postprocessing)
//!   │     └─ resume ─→ queued
//!   └─ error ←── (fail from analyzing, downloading, postprocessing)
//!         └─ retry ─→ queued
//! canceled: from any non-final state.
//! ```
//!
//! The scheduler applies every event with [`transition`] before writing the new state: an
//! invalid transition (e.g. a `Complete` arriving after a pause) is an error, not a corrupted
//! state.

use std::time::Duration;

use crate::download::DownloadStatus;
use crate::error::ErrorCode;

/// What happened to a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DownloadEvent {
    /// The scheduler starts the analysis of a download that was added without one.
    StartAnalysis,
    /// The scheduler starts yt-dlp (or the analysis finished and the download starts).
    StartDownload,
    /// yt-dlp moved on to post-processing (first `DVPP` line).
    StartPostprocess,
    /// yt-dlp exited successfully.
    Complete,
    /// The user pauses (or the app closes).
    Pause,
    /// The user resumes: the download goes back to the queue.
    Resume,
    /// yt-dlp failed (or was killed on timeout).
    Fail,
    /// Retry, manual or automatic: the download goes back to the queue.
    Retry,
    /// The user cancels.
    Cancel,
}

impl DownloadEvent {
    pub const ALL: [Self; 9] = [
        Self::StartAnalysis,
        Self::StartDownload,
        Self::StartPostprocess,
        Self::Complete,
        Self::Pause,
        Self::Resume,
        Self::Fail,
        Self::Retry,
        Self::Cancel,
    ];
}

/// Transition not allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid transition: {event:?} in state {from:?}")]
pub struct InvalidTransition {
    pub from: DownloadStatus,
    pub event: DownloadEvent,
}

/// New state after `event`, or an error if the event is not allowed in `from`.
pub fn transition(
    from: DownloadStatus,
    event: DownloadEvent,
) -> Result<DownloadStatus, InvalidTransition> {
    use DownloadEvent as E;
    use DownloadStatus as S;

    let to = match (from, event) {
        (S::Done | S::Canceled, _) => None,
        (_, E::Cancel) => Some(S::Canceled),

        (S::Queued, E::StartAnalysis) => Some(S::Analyzing),
        (S::Queued | S::Analyzing, E::StartDownload) => Some(S::Downloading),
        (S::Downloading, E::StartPostprocess) => Some(S::Postprocessing),
        // A download can finish without a visible post-processing step.
        (S::Downloading | S::Postprocessing, E::Complete) => Some(S::Done),

        // Pausing is allowed in post-processing too: on resume yt-dlp finds the files already
        // downloaded and only repeats the post-processing.
        (S::Queued | S::Analyzing | S::Downloading | S::Postprocessing, E::Pause) => {
            Some(S::Paused)
        }
        (S::Paused, E::Resume) | (S::Error, E::Retry) => Some(S::Queued),
        (S::Analyzing | S::Downloading | S::Postprocessing, E::Fail) => Some(S::Error),

        _ => None,
    };
    to.ok_or(InvalidTransition { from, event })
}

/// Automatic retries after the first attempt.
pub const MAX_AUTO_RETRIES: u32 = 3;

/// Wait before the next automatic attempt, or `None` if there is no retry.
///
/// `attempts` is the number of consecutive failures, including the one that just happened
/// ([`crate::download::DownloadRow::attempts`]). Only transient errors are retried
/// ([`ErrorCode::is_retryable`]), at most [`MAX_AUTO_RETRIES`] times, waiting 5 s, 30 s and 2 min.
pub fn auto_retry_delay(code: ErrorCode, attempts: u32) -> Option<Duration> {
    const DELAYS: [Duration; MAX_AUTO_RETRIES as usize] = [
        Duration::from_secs(5),
        Duration::from_secs(30),
        Duration::from_secs(120),
    ];
    if !code.is_retryable() {
        return None;
    }
    let index = usize::try_from(attempts.checked_sub(1)?).ok()?;
    DELAYS.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use DownloadEvent as E;
    use DownloadStatus as S;

    /// Complete table of valid transitions: every pair not listed must fail.
    const VALID: &[(DownloadStatus, DownloadEvent, DownloadStatus)] = &[
        (S::Queued, E::StartAnalysis, S::Analyzing),
        (S::Queued, E::StartDownload, S::Downloading),
        (S::Queued, E::Pause, S::Paused),
        (S::Queued, E::Cancel, S::Canceled),
        (S::Analyzing, E::StartDownload, S::Downloading),
        (S::Analyzing, E::Pause, S::Paused),
        (S::Analyzing, E::Fail, S::Error),
        (S::Analyzing, E::Cancel, S::Canceled),
        (S::Downloading, E::StartPostprocess, S::Postprocessing),
        (S::Downloading, E::Complete, S::Done),
        (S::Downloading, E::Pause, S::Paused),
        (S::Downloading, E::Fail, S::Error),
        (S::Downloading, E::Cancel, S::Canceled),
        (S::Postprocessing, E::Complete, S::Done),
        (S::Postprocessing, E::Pause, S::Paused),
        (S::Postprocessing, E::Fail, S::Error),
        (S::Postprocessing, E::Cancel, S::Canceled),
        (S::Paused, E::Resume, S::Queued),
        (S::Paused, E::Cancel, S::Canceled),
        (S::Error, E::Retry, S::Queued),
        (S::Error, E::Cancel, S::Canceled),
    ];

    #[test]
    fn every_pair_matches_the_table() {
        let mut checked = 0;
        for from in DownloadStatus::ALL {
            for event in DownloadEvent::ALL {
                let expected = VALID
                    .iter()
                    .find(|(f, e, _)| *f == from && *e == event)
                    .map(|(_, _, to)| *to);
                let actual = transition(from, event).ok();
                assert_eq!(actual, expected, "{from:?} + {event:?}");
                if actual.is_none() {
                    assert_eq!(
                        transition(from, event),
                        Err(InvalidTransition { from, event })
                    );
                }
                checked += 1;
            }
        }
        assert_eq!(checked, 72);
    }

    #[test]
    fn terminal_states_accept_nothing() {
        for from in DownloadStatus::ALL.into_iter().filter(|s| s.is_terminal()) {
            for event in DownloadEvent::ALL {
                assert!(transition(from, event).is_err(), "{from:?} + {event:?}");
            }
        }
    }

    #[test]
    fn every_non_terminal_state_can_be_canceled() {
        for from in DownloadStatus::ALL.into_iter().filter(|s| !s.is_terminal()) {
            assert_eq!(transition(from, E::Cancel), Ok(S::Canceled), "{from:?}");
        }
    }

    #[test]
    fn every_non_terminal_state_can_reach_done() {
        // Shortest path to Done through the table, for every non-final state.
        for start in DownloadStatus::ALL.into_iter().filter(|s| !s.is_terminal()) {
            let mut frontier = vec![start];
            let mut seen = vec![start];
            let mut reached = false;
            while let Some(state) = frontier.pop() {
                if state == S::Done {
                    reached = true;
                    break;
                }
                for event in DownloadEvent::ALL {
                    if let Ok(next) = transition(state, event)
                        && !seen.contains(&next)
                    {
                        seen.push(next);
                        frontier.push(next);
                    }
                }
            }
            assert!(reached, "{start:?} does not reach Done");
        }
    }

    #[test]
    fn complete_after_pause_is_rejected() {
        // yt-dlp finishes after the user already paused: the state stays Paused.
        let paused = transition(S::Downloading, E::Pause).expect("valid pause");
        assert!(transition(paused, E::Complete).is_err());
        assert!(transition(paused, E::Fail).is_err());
    }

    #[test]
    fn retry_delays_follow_the_backoff() {
        let delays: Vec<_> = (1..=5)
            .map(|attempts| auto_retry_delay(ErrorCode::Network, attempts))
            .collect();
        assert_eq!(
            delays,
            [
                Some(Duration::from_secs(5)),
                Some(Duration::from_secs(30)),
                Some(Duration::from_secs(120)),
                None,
                None
            ]
        );
        assert_eq!(
            auto_retry_delay(ErrorCode::RateLimited, 1),
            Some(Duration::from_secs(5))
        );
        assert_eq!(auto_retry_delay(ErrorCode::Network, 0), None);
        assert_eq!(auto_retry_delay(ErrorCode::Network, u32::MAX), None);
    }

    #[test]
    fn non_transient_errors_are_never_retried_automatically() {
        for code in [
            ErrorCode::Geo,
            ErrorCode::Private,
            ErrorCode::AgeRestricted,
            ErrorCode::LoginRequired,
            ErrorCode::Unavailable,
            ErrorCode::NotStarted,
            ErrorCode::FfmpegFailed,
            ErrorCode::Unsupported,
            ErrorCode::Drm,
            ErrorCode::DiskFull,
            ErrorCode::WriteFailed,
            ErrorCode::Unknown,
        ] {
            assert_eq!(auto_retry_delay(code, 1), None, "{code:?}");
        }
    }
}
