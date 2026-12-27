//! Sends the contents of the clipboard, which are too large for a [`ProtoEvent`].
//!
//! They are split into parts. Only a few of them are sent at once, so that they
//! neither fill the queues of the network nor delay input events. The receiver
//! answers each part with those it has, which tells the sender which ones were
//! lost and that it can send more.

use std::{
    collections::VecDeque,
    fmt::{self, Debug, Formatter},
    ops::Range,
    time::Duration,
};

use num_enum::{IntoPrimitive, TryFromPrimitive};

use crate::{EventType, ProtoEvent, ProtocolError};

/// Larger texts and images can't be sent.
pub const MAX_CLIPBOARD_SIZE: usize = 16 * 1024 * 1024;

/// Includes the names of the files.
const MAX_FILES_SIZE: usize = 100 * 1024 * 1024;

/// [`ClipboardSender::handle_timeout`] has to be called after this time.
pub const CLIPBOARD_RETRY_DELAY: Duration = Duration::from_millis(250);

/// The receiver may not answer because it runs an older version.
const MAX_TIMEOUTS: u32 = 5;

/// If it did answer before, some parts may be lost repeatedly.
const MAX_TIMEOUTS_ANSWERED: u32 = 20;

/// Parts that are sent without a response. Must be at most the number of bits
/// in a [`ProtoEvent::ClipboardAck`].
const WINDOW: usize = 64;

/// A part is lost if this many sent after it have arrived. Not immediately, as
/// the order can change.
const REORDERED: u64 = 3;

/// Fits in a single packet on any network, including the overhead of DTLS.
const PART_SIZE: usize = 1024;

/// type: u8, id: u32, kind: u8, size: u32, index: u32
const HEADER_SIZE: usize = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq, TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum ClipboardKind {
    /// encoded as UTF-8
    Text,
    Png,
    /// for each file the length of its name: u16, its size: u32, its name encoded
    /// as UTF-8 and its contents
    Files,
}

impl ClipboardKind {
    /// Larger contents can't be sent.
    pub const fn max_size(self) -> usize {
        match self {
            Self::Text | Self::Png => MAX_CLIPBOARD_SIZE,
            Self::Files => MAX_FILES_SIZE,
        }
    }
}

/// A part of the contents of the clipboard.
///
/// This is not a [`ProtoEvent`], as it exceeds [`crate::MAX_EVENT_SIZE`]. It must
/// only be sent to devices that sent [`ProtoEvent::Hello`], because v0.11.0
/// disconnects when receiving it.
#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardPart {
    /// parts of the same contents have the same id, that of later ones is higher
    id: u32,
    kind: ClipboardKind,
    /// size of the entire contents
    size: usize,
    index: usize,
    data: Vec<u8>,
}

/// The contents must never be logged.
impl Debug for ClipboardPart {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let Self {
            id,
            kind,
            size,
            index,
            ..
        } = self;
        write!(f, "ClipboardPart({id}, {kind:?}, {index}, {size} bytes)")
    }
}

impl ClipboardPart {
    /// Returns `None` if this is another type of message.
    pub fn decode(message: &[u8]) -> Option<Result<Self, ProtocolError>> {
        (message.first() == Some(&(EventType::ClipboardPart as u8)))
            .then(|| Self::decode_part(message).ok_or(ProtocolError::InvalidClipboardPart))
    }

    fn decode_part(message: &[u8]) -> Option<Self> {
        let (_, rest) = message.split_first()?;
        let (id, rest) = rest.split_first_chunk()?;
        let (&kind, rest) = rest.split_first()?;
        let (size, rest) = rest.split_first_chunk()?;
        let (index, data) = rest.split_first_chunk()?;
        let kind: ClipboardKind = kind.try_into().ok()?;
        let size = u32::from_be_bytes(*size) as usize;
        let index = u32::from_be_bytes(*index) as usize;
        let is_valid = size <= kind.max_size()
            && index < part_count(size)
            && data.len() == part_range(index, size).len();
        is_valid.then_some(Self {
            id: u32::from_be_bytes(*id),
            kind,
            size,
            index,
            data: data.to_vec(),
        })
    }
}

fn part_count(size: usize) -> usize {
    size.div_ceil(PART_SIZE)
}

fn part_range(index: usize, size: usize) -> Range<usize> {
    let start = index * PART_SIZE;
    start..size.min(start + PART_SIZE)
}

/// Sends contents to one device. Must only be used for a single connection.
/// All functions return the messages to send.
#[derive(Default)]
pub struct ClipboardSender {
    last_id: u32,
    current: Option<Outgoing>,
}

struct Outgoing {
    id: u32,
    kind: ClipboardKind,
    data: Vec<u8>,
    /// all parts before this one have arrived
    base: usize,
    /// The parts sent from there on, `None` if one has arrived.
    sent: VecDeque<Option<Sent>>,
    /// number of parts sent, including repeated ones
    sent_count: u64,
    /// whether a part has arrived since the last timeout
    progressed: bool,
    /// timeouts since a part has arrived
    timeouts: u32,
    max_timeouts: u32,
}

/// When a part was sent, as the number of parts sent before.
#[derive(Clone, Copy)]
struct Sent {
    first: u64,
    last: u64,
}

impl ClipboardSender {
    /// Replaces what is currently sent. Fails if it is empty or larger than
    /// [`ClipboardKind::max_size`].
    pub fn start(
        &mut self,
        kind: ClipboardKind,
        data: Vec<u8>,
    ) -> Result<Vec<Vec<u8>>, ProtocolError> {
        if data.is_empty() || data.len() > kind.max_size() {
            return Err(ProtocolError::InvalidClipboardSize(data.len()));
        }
        self.last_id = self.last_id.wrapping_add(1);
        let current = self.current.insert(Outgoing {
            id: self.last_id,
            kind,
            data,
            base: 0,
            sent: VecDeque::new(),
            sent_count: 0,
            progressed: false,
            timeouts: 0,
            max_timeouts: MAX_TIMEOUTS,
        });
        Ok(current.send_new())
    }

    /// Whether something did neither arrive nor was given up yet.
    pub fn is_sending(&self) -> bool {
        self.current.is_some()
    }

    /// Must be called every [`CLIPBOARD_RETRY_DELAY`] while sending. Gives up
    /// after some time without a response.
    pub fn handle_timeout(&mut self) -> Vec<Vec<u8>> {
        let Some(current) = &mut self.current else {
            return vec![];
        };
        if std::mem::take(&mut current.progressed) {
            return vec![];
        }
        current.timeouts += 1;
        if current.timeouts >= current.max_timeouts {
            self.current = None;
            return vec![];
        }
        current.send_again(|_| true)
    }

    /// Must be called for each [`ProtoEvent::ClipboardAck`]. Other events are ignored.
    pub fn handle_ack(&mut self, event: ProtoEvent) -> Vec<Vec<u8>> {
        let ProtoEvent::ClipboardAck {
            id,
            index,
            base,
            received,
        } = event
        else {
            return vec![];
        };
        let Some(current) = self.current.as_mut().filter(|c| c.id == id) else {
            return vec![];
        };
        let messages = current.handle_ack(index as usize, base as usize, received);
        if current.base == part_count(current.data.len()) {
            self.current = None;
        }
        messages
    }
}

impl Outgoing {
    fn handle_ack(&mut self, index: usize, base: usize, received: u64) -> Vec<Vec<u8>> {
        let sent_at = index.checked_sub(self.base);
        // If it was repeated, it is not known which one has arrived. Assuming the
        // last one would make those sent in between look lost.
        let sent_at = sent_at.and_then(|i| Some((*self.sent.get(i)?)?.first));

        for (part, sent) in (self.base..).zip(&mut self.sent) {
            // responses can arrive in any order, so the base may be an older one
            let has_arrived = part < base
                || (part - base < u64::BITS as usize && received & (1 << (part - base)) != 0);
            if has_arrived && sent.take().is_some() {
                self.progressed = true;
                self.timeouts = 0;
                self.max_timeouts = MAX_TIMEOUTS_ANSWERED;
            }
        }
        while self.sent.front().is_some_and(Option::is_none) {
            self.sent.pop_front();
            self.base += 1;
        }

        let mut messages = match sent_at {
            Some(sent_at) => self.send_again(|sent| sent + REORDERED <= sent_at),
            None => vec![],
        };
        messages.extend(self.send_new());
        messages
    }

    /// sends as many new parts as allowed
    fn send_new(&mut self) -> Vec<Vec<u8>> {
        let start = self.base + self.sent.len();
        let end = part_count(self.data.len()).min(self.base + WINDOW);
        (start..end)
            .map(|index| {
                self.sent.push_back(None);
                self.send(index)
            })
            .collect()
    }

    /// repeats the parts that have not arrived, depending on when they were sent
    fn send_again(&mut self, is_lost: impl Fn(u64) -> bool) -> Vec<Vec<u8>> {
        (self.base..self.base + self.sent.len())
            .filter_map(|index| {
                let sent = self.sent[index - self.base]?;
                is_lost(sent.last).then(|| self.send(index))
            })
            .collect()
    }

    fn send(&mut self, index: usize) -> Vec<u8> {
        let sent = &mut self.sent[index - self.base];
        *sent = Some(Sent {
            first: sent.map_or(self.sent_count, |s| s.first),
            last: self.sent_count,
        });
        self.sent_count += 1;
        let data = &self.data[part_range(index, self.data.len())];
        let mut message = Vec::with_capacity(HEADER_SIZE + data.len());
        message.push(EventType::ClipboardPart as u8);
        message.extend(self.id.to_be_bytes());
        message.push(self.kind as u8);
        message.extend((self.data.len() as u32).to_be_bytes());
        message.extend((index as u32).to_be_bytes());
        message.extend(data);
        message
    }
}

/// Receives contents of one device. Must only be used for a single connection.
#[derive(Default)]
pub struct ClipboardReceiver {
    current: Option<Incoming>,
}

struct Incoming {
    id: u32,
    kind: ClipboardKind,
    size: usize,
    /// all parts before this one have arrived
    base: usize,
    /// bit `i` is set if part `base + i` has arrived
    received: u64,
    /// empty once it is complete
    data: Vec<u8>,
}

impl ClipboardReceiver {
    /// Returns the response to send, if any, and the contents once they are complete.
    pub fn insert(
        &mut self,
        part: ClipboardPart,
    ) -> (Option<ProtoEvent>, Option<(ClipboardKind, Vec<u8>)>) {
        let ClipboardPart {
            id,
            kind,
            size,
            index,
            data,
        } = part;
        // a delayed part must not replace later contents
        let is_newer = |i: &Incoming| (id.wrapping_sub(i.id) as i32) > 0;
        if self.current.as_ref().is_none_or(is_newer) {
            self.current = Some(Incoming {
                id,
                kind,
                size,
                base: 0,
                received: 0,
                data: vec![0; size],
            });
        }
        let is_same = |c: &&mut Incoming| (c.id, c.kind, c.size) == (id, kind, size);
        let Some(current) = self.current.as_mut().filter(is_same) else {
            return (None, None);
        };
        let is_complete = current.insert(index, &data);
        let ack = ProtoEvent::ClipboardAck {
            id,
            index: index as u32,
            base: current.base as u32,
            received: current.received,
        };
        let contents = is_complete.then(|| (kind, std::mem::take(&mut current.data)));
        (Some(ack), contents)
    }
}

impl Incoming {
    /// returns whether this was the last missing part
    fn insert(&mut self, index: usize, data: &[u8]) -> bool {
        // otherwise repeated, as the last response could have been lost
        let Some(offset) = index.checked_sub(self.base) else {
            return false;
        };
        // more than allowed to send, or repeated
        if offset >= u64::BITS as usize || self.received & (1 << offset) != 0 {
            return false;
        }
        self.data[part_range(index, self.size)].copy_from_slice(data);
        self.received |= 1 << offset;
        while self.received & 1 != 0 {
            self.received >>= 1;
            self.base += 1;
        }
        self.base == part_count(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_EVENT_SIZE;
    use ClipboardKind::{Png, Text};

    /// parts of this data are all different
    fn data(size: usize) -> Vec<u8> {
        let numbers = (0u32..).flat_map(u32::to_be_bytes);
        numbers.take(size).collect()
    }

    fn start(data: Vec<u8>) -> (ClipboardSender, Vec<Vec<u8>>) {
        let mut sender = ClipboardSender::default();
        let messages = sender.start(Png, data).unwrap();
        (sender, messages)
    }

    fn part(message: &[u8]) -> ClipboardPart {
        ClipboardPart::decode(message).unwrap().unwrap()
    }

    /// returns the event as it is received
    fn transmit(event: ProtoEvent) -> ProtoEvent {
        let (buf, _): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        buf.try_into().unwrap()
    }

    #[derive(Default)]
    struct Stats {
        sent: usize,
        timeouts: usize,
        max_in_flight: usize,
        received: Vec<Vec<u8>>,
    }

    /// Delivers everything until nothing is sent anymore. `network` can change
    /// the messages that are on their way and tells whether to lose the next one.
    fn deliver(
        sender: &mut ClipboardSender,
        messages: Vec<Vec<u8>>,
        mut network: impl FnMut(&mut VecDeque<Vec<u8>>) -> bool,
    ) -> Stats {
        let mut receiver = ClipboardReceiver::default();
        let mut stats = Stats {
            sent: messages.len(),
            ..Default::default()
        };
        let mut in_flight = VecDeque::from(messages);
        while sender.is_sending() {
            stats.max_in_flight = stats.max_in_flight.max(in_flight.len());
            let is_lost = network(&mut in_flight);
            let answers = match in_flight.pop_front() {
                None => {
                    stats.timeouts += 1;
                    sender.handle_timeout()
                }
                Some(_) if is_lost => continue,
                Some(message) => {
                    let (ack, contents) = receiver.insert(part(&message));
                    stats.received.extend(contents.map(|(_, data)| data));
                    match network(&mut in_flight) {
                        true => continue,
                        false => sender.handle_ack(transmit(ack.unwrap())),
                    }
                }
            };
            stats.sent += answers.len();
            in_flight.extend(answers);
        }
        stats
    }

    #[test]
    fn contents_of_all_sizes_are_received() {
        for size in [
            1,
            PART_SIZE - 1,
            PART_SIZE,
            PART_SIZE + 1,
            WINDOW * PART_SIZE,
            WINDOW * PART_SIZE + 1,
            MAX_CLIPBOARD_SIZE,
        ] {
            let (mut sender, messages) = start(data(size));
            let stats = deliver(&mut sender, messages, |_| false);
            assert!(stats.received == [data(size)]);
            // nothing is repeated, and not everything is sent at once
            assert_eq!((stats.sent, stats.timeouts), (part_count(size), 0));
            assert!(stats.max_in_flight <= WINDOW);
        }
    }

    #[test]
    fn invalid_sizes_are_not_sent() {
        let mut sender = ClipboardSender::default();
        for size in [0, MAX_CLIPBOARD_SIZE + 1] {
            assert!(sender.start(Text, vec![0; size]).is_err());
        }
        assert!(!sender.is_sending());
    }

    #[test]
    fn changes_of_the_order() {
        // distance and the maximum number of parts that are sent
        for (distance, max_sent) in [(2, 201), (10, 250)] {
            let size = 200 * PART_SIZE + 7;
            let (mut sender, messages) = start(data(size));
            let mut i = 0;
            let stats = deliver(&mut sender, messages, |in_flight| {
                i += 1;
                if i % (4 * distance) == 0 && in_flight.len() > distance {
                    let delayed = in_flight.pop_front().unwrap();
                    in_flight.insert(distance, delayed);
                }
                false
            });
            assert_eq!(stats.received, [data(size)]);
            assert_eq!(stats.timeouts, 0);
            assert!(stats.sent <= max_sent, "{} sent", stats.sent);
        }
    }

    #[test]
    fn lost_parts_are_repeated_without_waiting() {
        let (mut sender, messages) = start(data(100 * PART_SIZE));
        let mut i = 0;
        // a single part, as every second call is for the response
        let stats = deliver(&mut sender, messages, |_| {
            i += 1;
            i == 21
        });
        assert_eq!(stats.received, [data(100 * PART_SIZE)]);
        assert_eq!((stats.sent, stats.timeouts), (101, 0));
    }

    #[test]
    fn unreliable_connections() {
        for (percent, max_timeouts) in [(1, 5), (30, 200)] {
            // deterministic, so that failures can be reproduced
            let mut state = 1u32;
            let size = 1000 * PART_SIZE + 1;
            let (mut sender, messages) = start(data(size));
            let stats = deliver(&mut sender, messages, |_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 16) % 100 < percent
            });
            assert!(stats.received == [data(size)], "{percent}%");
            assert!(stats.timeouts <= max_timeouts, "{}", stats.timeouts);
            // twice as many are necessary if a third of all messages is lost
            assert!(stats.sent < 1001 * (100 + 4 * percent as usize) / 100);
        }
    }

    #[test]
    fn repeated_contents_are_received_once() {
        let (mut sender, messages) = start(data(3 * PART_SIZE));
        let mut receiver = ClipboardReceiver::default();
        // all responses are lost
        let received = messages.iter().filter_map(|m| receiver.insert(part(m)).1);
        assert_eq!(received.count(), 1);
        let repeated = sender.handle_timeout();
        assert_eq!(repeated, messages);
        // a single response is enough
        let (ack, contents) = receiver.insert(part(&repeated[0]));
        assert!(contents.is_none());
        assert!(sender.handle_ack(transmit(ack.unwrap())).is_empty());
        assert!(!sender.is_sending());
    }

    #[test]
    fn delayed_parts_do_not_replace_later_contents() {
        let mut sender = ClipboardSender {
            // also if the id overflows
            last_id: u32::MAX - 1,
            ..Default::default()
        };
        let old = sender.start(Text, vec![b'a'; 2 * PART_SIZE]).unwrap();
        let new = sender.start(Text, vec![b'b'; 2 * PART_SIZE]).unwrap();
        let mut receiver = ClipboardReceiver::default();
        let mut received = vec![];
        for message in [&old[0], &new[0], &old[1], &new[1], &old[0]] {
            let (ack, contents) = receiver.insert(part(message));
            received.extend(contents);
            if let Some(ack) = ack {
                sender.handle_ack(transmit(ack));
            }
        }
        assert_eq!(received, [(Text, vec![b'b'; 2 * PART_SIZE])]);
        assert!(!sender.is_sending());
    }

    #[test]
    fn invalid_acknowledgements_are_ignored() {
        let mut sender = ClipboardSender::default();
        sender.start(Text, vec![b'a']).unwrap();
        sender.start(Text, vec![b'b'; 200 * PART_SIZE]).unwrap();
        let ack = |id, index, base, received| ProtoEvent::ClipboardAck {
            id,
            index,
            base,
            received,
        };
        // other contents
        sender.handle_ack(ack(1, 0, 1, 0));
        // parts that were not sent yet
        sender.handle_ack(ack(2, 90, 64, 1));
        sender.handle_ack(ack(2, u32::MAX, u32::MAX, u64::MAX));
        assert!(sender.is_sending());
    }

    #[test]
    fn gives_up_without_an_answer() {
        let (mut sender, messages) = start(vec![0]);
        for _ in 1..MAX_TIMEOUTS {
            assert_eq!(sender.handle_timeout(), messages);
        }
        assert!(sender.handle_timeout().is_empty());
        assert!(!sender.is_sending());
    }

    #[test]
    fn invalid_parts_are_rejected() {
        let (_, mut messages) = start(data(PART_SIZE + 1));
        let valid = messages.remove(1);
        assert!(ClipboardPart::decode(&valid).unwrap().is_ok());
        for len in 1..valid.len() {
            assert!(ClipboardPart::decode(&valid[..len]).unwrap().is_err());
        }
        // kind, size, index
        for (offset, bytes) in [
            (5, &[3u8][..]),
            (6, &0u32.to_be_bytes()),
            (6, &(MAX_CLIPBOARD_SIZE as u32 + 1).to_be_bytes()),
            (6, &u32::MAX.to_be_bytes()),
            (10, &0u32.to_be_bytes()),
            (10, &2u32.to_be_bytes()),
            (10, &u32::MAX.to_be_bytes()),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + bytes.len()].copy_from_slice(bytes);
            assert!(ClipboardPart::decode(&invalid).unwrap().is_err());
        }
        // files can be larger
        let mut files = valid.clone();
        files[5] = ClipboardKind::Files as u8;
        files[13] = 0;
        files.resize(HEADER_SIZE + PART_SIZE, 0);
        for (size, is_valid) in [(MAX_FILES_SIZE, true), (MAX_FILES_SIZE + 1, false)] {
            files[6..10].copy_from_slice(&(size as u32).to_be_bytes());
            assert_eq!(ClipboardPart::decode(&files).unwrap().is_ok(), is_valid);
        }
        assert!(ClipboardPart::decode(&[]).is_none());
        assert!(ClipboardPart::decode(&[EventType::Ping as u8]).is_none());
    }

    #[test]
    fn unexpected_parts_are_ignored() {
        let part = |size, index| ClipboardPart {
            id: 1,
            kind: Text,
            size,
            index,
            data: vec![b'a'; part_range(index, size).len()],
        };
        let mut receiver = ClipboardReceiver::default();
        receiver.insert(part(PART_SIZE + 1, 0));
        // another size
        let (ack, contents) = receiver.insert(part(MAX_CLIPBOARD_SIZE, 1));
        assert!(ack.is_none() && contents.is_none());
        // more than allowed at once
        let mut receiver = ClipboardReceiver::default();
        let (ack, _) = receiver.insert(part(MAX_CLIPBOARD_SIZE, 1000));
        assert!(matches!(
            ack,
            Some(ProtoEvent::ClipboardAck {
                base: 0,
                received: 0,
                ..
            })
        ));
    }

    #[test]
    fn contents_are_not_in_the_debug_output() {
        let mut sender = ClipboardSender::default();
        let messages = sender.start(Text, b"password".to_vec()).unwrap();
        assert_eq!(
            format!("{:?}", part(&messages[0])),
            "ClipboardPart(1, Text, 0, 8 bytes)"
        );
    }
}
