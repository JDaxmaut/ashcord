use crate::discord::{CoreEvent, Message};
use crossbeam_channel::{Receiver, Sender};

#[derive(Clone)]
pub struct EventBus {
    tx: Sender<CoreEvent>,
    rx: Receiver<CoreEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, rx) = crossbeam_channel::bounded(capacity);
        Self { tx, rx }
    }

    pub fn sender(&self) -> Sender<CoreEvent> {
        self.tx.clone()
    }

    pub fn receiver(&self) -> Receiver<CoreEvent> {
        self.rx.clone()
    }

    pub fn emit(&self, event: CoreEvent) -> crate::Result<()> {
        self.tx.send(event)?;
        Ok(())
    }

    pub fn emit_demo_message(&self, author: &str, content: &str) -> crate::Result<()> {
        self.emit(CoreEvent::MessageReceived(Message {
            id: uuid::Uuid::new_v4().to_string(),
            channel_id: "local-general".to_string(),
            author: author.to_string(),
            content: content.to_string(),
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        }))
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(1024)
    }
}
