use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message;

use crate::error::{Error, Result};
use crate::sync::lock;

/// Frames waiting to go out on the device socket; empty while it is not connected.
#[derive(Clone, Default)]
pub(crate) struct Outbox {
    sender: Arc<Mutex<Option<UnboundedSender<Message>>>>,
}

impl Outbox {
    pub(crate) fn connect(&self, sender: UnboundedSender<Message>) {
        *lock(&self.sender) = Some(sender);
    }

    pub(crate) fn disconnect(&self) {
        *lock(&self.sender) = None;
    }

    fn send(&self, message: Message) -> Result<()> {
        let sender = lock(&self.sender).clone().ok_or(Error::NotConnected)?;
        sender.send(message).map_err(|_| Error::NotConnected)
    }

    pub(crate) fn send_json(&self, frame: &impl Serialize) -> Result<()> {
        self.send(Message::text(serde_json::to_string(frame)?))
    }

    pub(crate) fn send_text(&self, frame: &str) -> Result<()> {
        self.send(Message::text(frame))
    }

    pub(crate) fn send_binary(&self, frame: Vec<u8>) -> Result<()> {
        self.send(Message::binary(frame))
    }
}
