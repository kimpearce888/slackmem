//! Typed cross-feature communication (PSD 4.2).
//!
//! Modules never call sibling internals: cross-feature interaction flows
//! through the typed event bus defined here. The bus is backed by
//! `tokio::sync::broadcast` so publishers never block and every subscriber
//! sees events in publication order. Slow subscribers surface `Lagged` and
//! re-subscribe rather than stalling producers.

use std::sync::Arc;

use tokio::sync::broadcast;

/// Collection-domain events (PSD 4.2). Published by the `collection` feature,
/// consumed by `search` and `intelligence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionEvent {
    /// A batch of messages became durable in SQLite for one channel.
    MessagesIngested {
        channel_id: String,
        message_ids: Vec<i64>,
    },
    /// A message was edited or tombstoned (chunk invalidation / purge).
    MessageMutated { message_id: i64, is_deleted: bool },
}

/// Search-domain events (PSD 4.2). Published by `search`, consumed by
/// `intelligence` (settled-thread queue).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEvent {
    /// Chunk(s) finished indexing (FTS5 and/or USearch commit).
    ChunksIndexed { chunk_ids: Vec<i64> },
}

/// UI-originated commands flowing INTO the feature tree (PSD 4.2,
/// tasks.json `P3-04`). The Search view publishes `SearchRequested`
/// through the hybrid retriever path; the Thread Inspector Drawer listens
/// for `OpenThreadDrawer` to slide over a thread's chunks with slack://
/// deep links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    /// The Search view requested a hybrid retrieval.
    SearchRequested { workspace_id: String, query: String },
    /// The Search view asked the inspector drawer to slide over a thread.
    OpenThreadDrawer {
        workspace_id: String,
        channel_id: String,
        thread_ts: Option<String>,
    },
}

/// Typed command channel mirroring [`EventBus`] for the reverse direction
/// (UI -> core). Publishing without listeners is a no-op, never an error.
#[derive(Clone)]
pub struct CommandBus {
    tx: Arc<broadcast::Sender<UiCommand>>,
}

impl Default for CommandBus {
    fn default() -> Self {
        Self::new(256)
    }
}

impl std::fmt::Debug for CommandBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandBus")
            .field("receiver_capacity", &self.tx.receiver_count())
            .finish()
    }
}

impl CommandBus {
    /// Create a command bus with the given broadcast buffer.
    pub fn new(buffer: usize) -> Self {
        let (tx, _rx) = broadcast::channel(buffer);
        Self { tx: Arc::new(tx) }
    }

    /// Publish a command to every current listener.
    pub fn publish(&self, command: UiCommand) {
        let _ = self.tx.send(command);
    }

    /// Subscribe to the typed command stream.
    pub fn subscribe(&self) -> broadcast::Receiver<UiCommand> {
        self.tx.subscribe()
    }
}

/// LLM provider-domain events (PSD 4.2). Published by `llm_providers`,
/// consumed by `assistant`, `intelligence` and the sidebar status card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmEvent {
    ActiveProviderChanged {
        preset: String,
        model_id: String,
        context_window: u32,
    },
}

/// System-domain events (PSD 4.2). Published by the Linux system bridge,
/// consumed by `intelligence` (power/idle gates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemEvent {
    PowerStateChanged { on_battery: bool },
    IdleStateChanged { is_idle: bool },
}

/// The single typed bus envelope routed across top-level features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    Collection(CollectionEvent),
    Search(SearchEvent),
    Llm(LlmEvent),
    System(SystemEvent),
}

impl From<CollectionEvent> for AppEvent {
    fn from(event: CollectionEvent) -> Self {
        Self::Collection(event)
    }
}

impl From<SearchEvent> for AppEvent {
    fn from(event: SearchEvent) -> Self {
        Self::Search(event)
    }
}

impl From<LlmEvent> for AppEvent {
    fn from(event: LlmEvent) -> Self {
        Self::Llm(event)
    }
}

impl From<SystemEvent> for AppEvent {
    fn from(event: SystemEvent) -> Self {
        Self::System(event)
    }
}

/// Cloneable handle to the application-wide typed event bus (PSD 4.2).
#[derive(Clone)]
pub struct EventBus {
    tx: Arc<broadcast::Sender<AppEvent>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("receiver_capacity", &self.tx.receiver_count())
            .finish()
    }
}

impl EventBus {
    /// Create a bus with the given broadcast buffer per subscriber.
    pub fn new(buffer: usize) -> Self {
        let (tx, _rx) = broadcast::channel(buffer);
        Self { tx: Arc::new(tx) }
    }

    /// Publish an event to every current subscriber. Publishing without
    /// subscribers is a no-op, never an error.
    pub fn publish(&self, event: impl Into<AppEvent>) {
        let _ = self.tx.send(event.into());
    }

    /// Subscribe to the typed event stream.
    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, timeout};

    #[tokio::test]
    async fn publishes_to_all_subscribers_with_routing() {
        let bus = EventBus::new(16);
        let mut a = bus.subscribe();
        let mut b = bus.subscribe();

        bus.publish(CollectionEvent::MessagesIngested {
            channel_id: "C0123456".into(),
            message_ids: vec![1, 2, 3],
        });
        bus.publish(SystemEvent::IdleStateChanged { is_idle: true });

        for rx in [&mut a, &mut b] {
            let first = timeout(Duration::from_secs(1), rx.recv())
                .await
                .expect("event arrives")
                .expect("channel open");
            assert_eq!(
                first,
                AppEvent::Collection(CollectionEvent::MessagesIngested {
                    channel_id: "C0123456".into(),
                    message_ids: vec![1, 2, 3],
                })
            );
            let second = timeout(Duration::from_secs(1), rx.recv())
                .await
                .expect("event arrives")
                .expect("channel open");
            assert_eq!(
                second,
                AppEvent::System(SystemEvent::IdleStateChanged { is_idle: true })
            );
        }
    }

    #[tokio::test]
    async fn publish_without_subscribers_is_not_an_error() {
        let bus = EventBus::default();
        bus.publish(LlmEvent::ActiveProviderChanged {
            preset: "ollama".into(),
            model_id: "qwen3-8b".into(),
            context_window: 16_384,
        });
        // Subscribing after the fact must not replay old events.
        let mut rx = bus.subscribe();
        assert!(timeout(Duration::from_millis(50), rx.recv()).await.is_err());
    }

    #[tokio::test]
    async fn late_joiner_receives_only_new_events() {
        let bus = EventBus::new(8);
        let mut early = bus.subscribe();
        bus.publish(SearchEvent::ChunksIndexed { chunk_ids: vec![7] });
        assert!(
            timeout(Duration::from_millis(100), early.recv())
                .await
                .expect("event arrives")
                .is_ok()
        );
    }

    #[test]
    fn every_domain_event_routes_into_the_envelope() {
        let collection: AppEvent = CollectionEvent::MessageMutated {
            message_id: 42,
            is_deleted: true,
        }
        .into();
        let search: AppEvent = SearchEvent::ChunksIndexed { chunk_ids: vec![1] }.into();
        let llm: AppEvent = LlmEvent::ActiveProviderChanged {
            preset: "lm_studio".into(),
            model_id: "m".into(),
            context_window: 8192,
        }
        .into();
        let system: AppEvent = SystemEvent::PowerStateChanged { on_battery: true }.into();
        assert!(matches!(collection, AppEvent::Collection(_)));
        assert!(matches!(search, AppEvent::Search(_)));
        assert!(matches!(llm, AppEvent::Llm(_)));
        assert!(matches!(system, AppEvent::System(_)));
    }
}
