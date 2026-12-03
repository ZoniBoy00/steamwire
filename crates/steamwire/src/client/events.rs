use super::queue::{Item, QueueReceiver};
use crate::enums::EMsg;
use crate::messages::Packet;

/// Something that happened on the connection.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// A message that no job or waiter consumed.
    Message(Packet),
    /// The connection is gone. No more events follow.
    Disconnected {
        /// Whether [`SteamClient::disconnect`](crate::SteamClient::disconnect)
        /// or [`SteamClient::log_off`](crate::SteamClient::log_off) was called.
        user_initiated: bool,
    },
    /// This many events were dropped here because they weren't read in
    /// time: only with [`Config::event_capacity`](crate::Config::event_capacity).
    Lagged(u64),
}

/// The receiving end of a client's events.
#[derive(Debug)]
pub struct Events {
    pub(super) rx: QueueReceiver<Event>,
}

impl Events {
    /// Events that never come, for code that takes a client's events away.
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self { rx: super::queue::queue(None).1 }
    }

    /// The next event, or `None` once the client is gone. Cancel-safe.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await.map(event)
    }

    /// The next event if one is waiting, without waiting.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.rx.try_recv().flatten().map(event)
    }

    /// How many events wait unread.
    pub fn len(&self) -> usize {
        self.rx.len()
    }

    /// Whether no event waits.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The next message, skipping nothing but [`Event::Lagged`]; `None` once
    /// disconnected.
    pub async fn recv_packet(&mut self) -> Option<Packet> {
        loop {
            match self.recv().await? {
                Event::Message(packet) => return Some(packet),
                Event::Disconnected { .. } => return None,
                Event::Lagged(_) => {}
            }
        }
    }

    /// The next message of the given type; other messages are dropped.
    /// `None` when the connection ends first.
    pub async fn recv_msg(&mut self, emsg: EMsg) -> Option<Packet> {
        while let Some(event) = self.recv().await {
            match event {
                Event::Message(packet) if packet.emsg == emsg => return Some(packet),
                Event::Message(_) | Event::Lagged(_) => {}
                Event::Disconnected { .. } => return None,
            }
        }
        None
    }
}

fn event(item: Item<Event>) -> Event {
    match item {
        Item::Value(event) => event,
        Item::Lagged(n) => Event::Lagged(n),
    }
}
