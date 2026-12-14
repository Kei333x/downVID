//! Wires `dv-subs` into the app: settings from the database, the `subs://checked` event and
//! the periodic task.

use std::sync::Arc;

use dv_core::{Settings, SubscriptionChecked};
use dv_extractor::analyze::AnalyzeTools;
use dv_queue::Queue;
use dv_store::Store;
use dv_subs::{Checker, Scheduler, SubsHost, TICK};
use tauri::AppHandle;
use tauri_specta::Event;

use crate::api::subscriptions::SubsChecked;
use crate::downloads::load_settings;

/// `dv-subs` host: reads the saved settings and forwards the result to the window.
pub struct TauriHost {
    app: AppHandle,
    store: Store,
}

impl SubsHost for TauriHost {
    async fn settings(&self) -> Settings {
        load_settings(&self.store).await
    }

    fn checked(&self, event: &SubscriptionChecked) {
        let payload = SubsChecked {
            checked: event.clone(),
        };
        if let Err(err) = payload.emit_to(&self.app, crate::MAIN_WINDOW) {
            log::warn!("subs://checked event not sent: {err}");
        }
    }
}

/// Subscription checker and its periodic task, started with the app.
pub struct Subs {
    pub checker: Arc<Checker<TauriHost>>,
    pub scheduler: Scheduler,
}

impl Subs {
    /// Starts the periodic task (one pass immediately, then every minute).
    pub fn start(app: AppHandle, store: Store, queue: Queue, tools: AnalyzeTools) -> Self {
        let host = TauriHost {
            app,
            store: store.clone(),
        };
        let checker = Arc::new(Checker::new(store, queue, tools, host));
        let scheduler = Scheduler::spawn(Arc::clone(&checker), TICK);
        Self { checker, scheduler }
    }
}
