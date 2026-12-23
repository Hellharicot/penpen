//! Events emitted while a reply streams from a provider.

#[derive(Debug)]
pub enum SseEvent {
    Text(String),
    Thinking(String),
    Done,
}
