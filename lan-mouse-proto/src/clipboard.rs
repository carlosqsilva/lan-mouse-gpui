//! Sends the text in the clipboard, which is too large for a [`ProtoEvent`].
//!
//! It is split into parts. The receiver answers each of them with all parts it
//! has, so that the sender only repeats those that were lost.

use std::{
    fmt::{self, Debug, Formatter},
    time::Duration,
};

use crate::{EventType, ProtoEvent, ProtocolError};

/// Larger texts can't be sent.
pub const MAX_CLIPBOARD_SIZE: usize = MAX_PARTS * PART_SIZE;

/// Parts that are not acknowledged after this time should be repeated.
pub const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(250);

/// The receiver may not answer because it runs an older version.
const MAX_UNANSWERED_ATTEMPTS: u32 = 5;

/// The received parts are the bits of a `u64`.
const MAX_PARTS: usize = u64::BITS as usize;

/// Fits in a single packet on any network, including the overhead of DTLS.
const PART_SIZE: usize = 1024;

/// type: u8, id: u32, size: u32, index: u8
const HEADER_SIZE: usize = 10;

/// A part of the text in the clipboard.
///
/// This is not a [`ProtoEvent`], as it exceeds [`crate::MAX_EVENT_SIZE`]. It must
/// only be sent to devices that sent [`ProtoEvent::Hello`], because v0.11.0
/// disconnects when receiving it.
#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardPart {
    /// parts of the same text have the same id, that of later ones is higher
    id: u32,
    /// size of the entire text
    size: usize,
    index: u8,
    data: Vec<u8>,
}

/// The contents must never be logged.
impl Debug for ClipboardPart {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let Self {
            id, size, index, ..
        } = self;
        write!(f, "ClipboardPart({id}, {index}, {size} bytes)")
    }
}

impl ClipboardPart {
    fn encode(&self) -> Vec<u8> {
        let mut message = Vec::with_capacity(HEADER_SIZE + self.data.len());
        message.push(EventType::ClipboardPart as u8);
        message.extend(self.id.to_be_bytes());
        message.extend((self.size as u32).to_be_bytes());
        message.push(self.index);
        message.extend(&self.data);
        message
    }

    /// Returns `None` if this is another type of message.
    pub fn decode(message: &[u8]) -> Option<Result<Self, ProtocolError>> {
        (message.first() == Some(&(EventType::ClipboardPart as u8)))
            .then(|| Self::decode_part(message).ok_or(ProtocolError::InvalidClipboardPart))
    }

    fn decode_part(message: &[u8]) -> Option<Self> {
        let (_, rest) = message.split_first()?;
        let (id, rest) = rest.split_first_chunk()?;
        let (size, rest) = rest.split_first_chunk()?;
        let (&index, data) = rest.split_first()?;
        let size = u32::from_be_bytes(*size) as usize;
        let is_valid = size <= MAX_CLIPBOARD_SIZE
            && (index as usize) < part_count(size)
            && data.len() == part_range(index.into(), size).len();
        is_valid.then(|| Self {
            id: u32::from_be_bytes(*id),
            size,
            index,
            data: data.to_vec(),
        })
    }
}

fn part_count(size: usize) -> usize {
    size.div_ceil(PART_SIZE)
}

fn part_range(index: usize, size: usize) -> std::ops::Range<usize> {
    let start = index * PART_SIZE;
    start..size.min(start + PART_SIZE)
}

/// the bits of all parts
fn all_parts(size: usize) -> u64 {
    u64::MAX >> (MAX_PARTS - part_count(size))
}

/// Sends texts to one device. Must only be used for a single connection.
#[derive(Default)]
pub struct ClipboardSender {
    last_id: u32,
    text: Option<Unsent>,
}

struct Unsent {
    text: Vec<u8>,
    /// acknowledged parts
    received: u64,
    /// attempts since a part was acknowledged
    attempts: u32,
}

impl ClipboardSender {
    /// Replaces the text that is currently sent. Fails if it is empty or larger
    /// than [`MAX_CLIPBOARD_SIZE`].
    pub fn set_text(&mut self, text: String) -> Result<(), ProtocolError> {
        if text.is_empty() || text.len() > MAX_CLIPBOARD_SIZE {
            return Err(ProtocolError::InvalidClipboardSize(text.len()));
        }
        self.last_id = self.last_id.wrapping_add(1);
        self.text = Some(Unsent {
            text: text.into_bytes(),
            received: 0,
            attempts: 0,
        });
        Ok(())
    }

    /// Whether a text was neither acknowledged nor given up yet.
    pub fn is_sending(&self) -> bool {
        self.text.is_some()
    }

    /// Returns the messages to send now. Has to be called again after
    /// [`CLIPBOARD_RETRY_DELAY`], until there are none.
    pub fn next_messages(&mut self) -> Vec<Vec<u8>> {
        // give up if there is no answer
        self.text.take_if(|t| t.attempts >= MAX_UNANSWERED_ATTEMPTS);
        let Some(unsent) = &mut self.text else {
            return vec![];
        };
        unsent.attempts += 1;
        let size = unsent.text.len();
        (0..part_count(size))
            .filter(|index| unsent.received & (1 << index) == 0)
            .map(|index| {
                ClipboardPart {
                    id: self.last_id,
                    size,
                    index: index as u8,
                    data: unsent.text[part_range(index, size)].to_vec(),
                }
                .encode()
            })
            .collect()
    }

    /// Must be called for each [`ProtoEvent::ClipboardAck`]. Other events are ignored.
    pub fn handle_ack(&mut self, event: ProtoEvent) {
        let ProtoEvent::ClipboardAck { id, received } = event else {
            return;
        };
        let Some(unsent) = self.text.as_mut().filter(|_| id == self.last_id) else {
            return;
        };
        let all = all_parts(unsent.text.len());
        let new = received & all & !unsent.received;
        if new != 0 {
            // acknowledgements can arrive in any order
            unsent.received |= new;
            unsent.attempts = 0;
        }
        if unsent.received == all {
            self.text = None;
        }
    }
}

/// Receives texts of one device. Must only be used for a single connection.
#[derive(Default)]
pub struct ClipboardReceiver {
    current: Option<Incoming>,
}

struct Incoming {
    id: u32,
    size: usize,
    received: u64,
    /// empty once it is complete
    text: Vec<u8>,
}

impl ClipboardReceiver {
    /// Returns the response to send, if any, and the text once it is complete.
    pub fn insert(
        &mut self,
        part: ClipboardPart,
    ) -> (Option<ProtoEvent>, Option<Result<String, ProtocolError>>) {
        let ClipboardPart {
            id,
            size,
            index,
            data,
        } = part;
        // a delayed part must not replace a later text
        let is_newer = |i: &Incoming| (id.wrapping_sub(i.id) as i32) > 0;
        if self.current.as_ref().is_none_or(is_newer) {
            self.current = Some(Incoming {
                id,
                size,
                received: 0,
                text: vec![0; size],
            });
        }
        let current = self
            .current
            .as_mut()
            .filter(|c| (c.id, c.size) == (id, size));
        let Some(current) = current else {
            return (None, None);
        };

        let bit = 1 << index;
        let is_new = current.received & bit == 0;
        current.received |= bit;
        let ack = ProtoEvent::ClipboardAck {
            id,
            received: current.received,
        };
        // answered again, as the last response could have been lost
        if !is_new {
            return (Some(ack), None);
        }
        current.text[part_range(index.into(), size)].copy_from_slice(&data);
        let text = (current.received == all_parts(size)).then(|| {
            String::from_utf8(std::mem::take(&mut current.text))
                .map_err(|_| ProtocolError::InvalidClipboardText)
        });
        (Some(ack), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_EVENT_SIZE;

    fn sender(text: &str) -> ClipboardSender {
        let mut sender = ClipboardSender::default();
        sender.set_text(text.into()).unwrap();
        sender
    }

    /// a text of this size with different parts
    fn text(size: usize) -> String {
        let mut text = String::new();
        for i in 0.. {
            // characters are split between parts
            let next = format!("{i}€");
            if text.len() + next.len() > size {
                break;
            }
            text += &next;
        }
        let missing = size - text.len();
        text + &"a".repeat(missing)
    }

    fn part(message: &[u8]) -> ClipboardPart {
        ClipboardPart::decode(message).unwrap().unwrap()
    }

    /// returns the event as it is received
    fn transmit(event: ProtoEvent) -> ProtoEvent {
        let (buf, _): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        buf.try_into().unwrap()
    }

    /// Delivers the messages and the responses, returns the received texts.
    fn deliver(
        sender: &mut ClipboardSender,
        receiver: &mut ClipboardReceiver,
        messages: &[Vec<u8>],
    ) -> Vec<String> {
        let mut texts = vec![];
        for message in messages {
            let (ack, text) = receiver.insert(part(message));
            if let Some(ack) = ack {
                sender.handle_ack(transmit(ack));
            }
            texts.extend(text.map(Result::unwrap));
        }
        texts
    }

    #[test]
    fn texts_of_all_sizes_are_received() {
        for size in [
            1,
            PART_SIZE - 1,
            PART_SIZE,
            PART_SIZE + 1,
            MAX_CLIPBOARD_SIZE - 1,
            MAX_CLIPBOARD_SIZE,
        ] {
            let text = text(size);
            let mut sender = sender(&text);
            let messages = sender.next_messages();
            assert_eq!(messages.len(), size.div_ceil(PART_SIZE));
            let received = deliver(&mut sender, &mut Default::default(), &messages);
            assert_eq!(received, [text]);
            assert!(sender.next_messages().is_empty());
        }
    }

    #[test]
    fn invalid_sizes_are_not_sent() {
        let mut sender = ClipboardSender::default();
        for size in [0, MAX_CLIPBOARD_SIZE + 1] {
            assert!(sender.set_text("a".repeat(size)).is_err());
        }
        assert!(sender.next_messages().is_empty());
    }

    #[test]
    fn the_order_does_not_matter() {
        let text = text(10 * PART_SIZE + 7);
        let mut sender = sender(&text);
        let mut messages = sender.next_messages();
        messages.reverse();
        messages.swap(2, 7);
        let received = deliver(&mut sender, &mut Default::default(), &messages);
        assert_eq!(received, [text]);
    }

    #[test]
    fn only_lost_parts_are_repeated() {
        let text = text(5 * PART_SIZE);
        let (mut sender, mut receiver) = (sender(&text), Default::default());
        let mut messages = sender.next_messages();
        let lost = [messages.remove(3), messages.remove(1)];
        assert!(deliver(&mut sender, &mut receiver, &messages).is_empty());
        let repeated = sender.next_messages();
        assert_eq!(repeated, [lost[1].clone(), lost[0].clone()]);
        assert_eq!(deliver(&mut sender, &mut receiver, &repeated), [text]);
        assert!(sender.next_messages().is_empty());
    }

    #[test]
    fn repeated_texts_are_received_once() {
        let text = text(3 * PART_SIZE);
        let (mut sender, mut receiver) = (sender(&text), ClipboardReceiver::default());
        // all responses are lost
        let mut received = vec![];
        for message in sender.next_messages() {
            received.extend(receiver.insert(part(&message)).1.map(Result::unwrap));
        }
        assert_eq!(received, [text]);
        let repeated = sender.next_messages();
        assert_eq!(repeated.len(), 3);
        // a single response is enough
        assert!(deliver(&mut sender, &mut receiver, &repeated[..1]).is_empty());
        assert!(sender.next_messages().is_empty());
    }

    #[test]
    fn unreliable_connections() {
        // deterministic, so that failures can be reproduced
        let mut state = 1u32;
        let mut is_lost = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % 10 < 3
        };
        let text = text(MAX_CLIPBOARD_SIZE);
        let (mut sender, mut receiver) = (sender(&text), ClipboardReceiver::default());
        let mut received = vec![];
        loop {
            let messages = sender.next_messages();
            if messages.is_empty() {
                break;
            }
            for message in messages.iter().rev() {
                if is_lost() {
                    continue;
                }
                let (ack, text) = receiver.insert(part(message));
                received.extend(text.map(Result::unwrap));
                if !is_lost() {
                    sender.handle_ack(transmit(ack.unwrap()));
                }
            }
        }
        assert_eq!(received, [text]);
    }

    #[test]
    fn delayed_parts_do_not_replace_later_texts() {
        let mut sender = sender(&"a".repeat(2 * PART_SIZE));
        // also if the id overflows
        sender.last_id = u32::MAX;
        let old = sender.next_messages();
        let new_text = "b".repeat(2 * PART_SIZE);
        sender.set_text(new_text.clone()).unwrap();
        let new = sender.next_messages();

        let messages = [&old[0], &new[0], &old[1], &new[1], &old[0]].map(Vec::clone);
        let received = deliver(&mut sender, &mut Default::default(), &messages);
        assert_eq!(received, [new_text]);
        assert!(sender.next_messages().is_empty());
    }

    #[test]
    fn acknowledgements_of_other_texts_are_ignored() {
        let mut sender = sender("old");
        sender.set_text("new".into()).unwrap();
        sender.handle_ack(ProtoEvent::ClipboardAck { id: 1, received: 1 });
        // not a part of this text
        sender.handle_ack(ProtoEvent::ClipboardAck { id: 2, received: 2 });
        assert_eq!(sender.next_messages().len(), 1);
    }

    #[test]
    fn gives_up_without_an_answer() {
        let mut sender = sender("text");
        for _ in 0..MAX_UNANSWERED_ATTEMPTS {
            assert_eq!(sender.next_messages().len(), 1);
        }
        assert!(sender.next_messages().is_empty());
    }

    #[test]
    fn invalid_parts_are_rejected() {
        let valid = sender(&"a".repeat(PART_SIZE + 1)).next_messages().remove(1);
        assert!(ClipboardPart::decode(&valid).unwrap().is_ok());
        for len in 1..valid.len() {
            assert!(ClipboardPart::decode(&valid[..len]).unwrap().is_err());
        }
        // id, size, index
        for (offset, bytes) in [
            (5, &0u32.to_be_bytes()[..]),
            (5, &(MAX_CLIPBOARD_SIZE as u32 + 1).to_be_bytes()),
            (5, &u32::MAX.to_be_bytes()),
            (9, &[0]),
            (9, &[2]),
            (9, &[u8::MAX]),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + bytes.len()].copy_from_slice(bytes);
            assert!(ClipboardPart::decode(&invalid).unwrap().is_err());
        }
        assert!(ClipboardPart::decode(&[]).is_none());
        assert!(ClipboardPart::decode(&[EventType::Ping as u8]).is_none());
    }

    #[test]
    fn parts_with_another_size_are_ignored() {
        let mut receiver = ClipboardReceiver::default();
        let part = |size, index: u8| ClipboardPart {
            id: 1,
            size,
            index,
            data: vec![b'a'; part_range(index.into(), size).len()],
        };
        receiver.insert(part(PART_SIZE + 1, 0));
        let (ack, text) = receiver.insert(part(MAX_CLIPBOARD_SIZE, 63));
        assert!(ack.is_none() && text.is_none());
    }

    #[test]
    fn invalid_utf8_is_an_error() {
        let part = ClipboardPart {
            id: 1,
            size: 1,
            index: 0,
            data: vec![0xff],
        };
        let (ack, text) = ClipboardReceiver::default().insert(part);
        // repeating it does not help
        assert!(ack.is_some());
        assert!(matches!(
            text,
            Some(Err(ProtocolError::InvalidClipboardText))
        ));
    }

    #[test]
    fn contents_are_not_in_the_debug_output() {
        let message = sender("password").next_messages().remove(0);
        assert_eq!(
            format!("{:?}", part(&message)),
            "ClipboardPart(1, 0, 8 bytes)"
        );
    }
}
