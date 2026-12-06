use genea_domain::EntityKind;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// Event shared by the TUI, the embedded web server and future interfaces.
/// It is a UI notification, never a mutation command: mutations go through
/// application services.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    ViewRequested {
        /// `person`, `tree` or `timeline`.
        view: String,
        target: Option<String>,
    },
    SelectionChanged {
        kind: EntityKind,
        id: String,
    },
    DataChanged {
        kind: EntityKind,
        id: String,
    },
    /// Many entities of a kind changed at once (imports). Distinct from
    /// `DataChanged` so no consumer tries to reload a synthetic id like
    /// `gedcom-import` as if it were an entity.
    BulkChanged {
        kind: EntityKind,
    },
    Status {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct UiBus {
    sender: broadcast::Sender<UiEvent>,
}

impl UiBus {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(1));
        Self { sender }
    }

    pub fn publish(&self, event: UiEvent) {
        // A missing receiver is normal (web disabled, TUI restarting).
        let _ = self.sender.send(event);
    }

    pub fn request_view(&self, view: impl Into<String>, target: Option<String>) {
        self.publish(UiEvent::ViewRequested {
            view: view.into(),
            target,
        });
    }

    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<UiEvent> {
        self.sender.subscribe()
    }
}

impl Default for UiBus {
    fn default() -> Self {
        Self::new(256)
    }
}
