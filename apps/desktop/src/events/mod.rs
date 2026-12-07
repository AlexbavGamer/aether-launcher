use std::sync::Arc;

use instance_manager::EventSink;
use launcher_core::{EventPayload, StratusEvent};
use tauri::{AppHandle, Emitter};

/// Forwards domain events to the frontend over Tauri IPC.
/// The sink is the only place in the codebase that knows about
/// `AppHandle`; the domain crates only know the `EventSink` trait.
#[derive(Clone)]
pub struct TauriEventSink {
    app: AppHandle,
}

impl TauriEventSink {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    pub fn into_arc(self) -> Arc<dyn EventSink> {
        Arc::new(self)
    }
}

impl EventSink for TauriEventSink {
    fn emit(&self, event: StratusEvent, payload: EventPayload) {
        // Emitting is best-effort: if no window is listening yet,
        // the persisted job/instance state is still the source of
        // truth and the frontend re-reads it on load.
        if let Err(err) = self.app.emit(event.name(), payload) {
            tracing::warn!(event = event.name(), "failed to emit event: {err}");
        }
    }
}
