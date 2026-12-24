use input_event::geometry::{Bounds, EdgeRange, round_fraction};

use crate::{LAYOUT_PART_SIZE, Position, ProtoEvent, ProtocolError};

/// maximum number of devices in a layout, besides the sender and the receiver
pub const MAX_LAYOUT_DEVICES: u8 = 16;

/// Where a device is, from the view of the receiver.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutPlace {
    /// where the cursor crosses
    pub pos: Position,
    pub range: EdgeRange,
    /// Where it really is. Devices that don't touch each other still have a
    /// place where the cursor crosses, which can't be used to calculate the
    /// view of a third device.
    pub bounds: Bounds,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutDevice {
    /// first bytes of the fingerprint
    pub id: [u8; 16],
    pub place: LayoutPlace,
}

/// How all devices are arranged, from the view of the receiver.
/// Sent in parts, see [`Layout::events`] and [`LayoutParts`].
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// when it was changed, in milliseconds. The latest change is used.
    pub time: u64,
    /// place of the sender
    pub sender: LayoutPlace,
    /// at most [`MAX_LAYOUT_DEVICES`], more are not sent
    pub others: Vec<LayoutDevice>,
}

impl Layout {
    /// the messages to send
    pub fn events(&self) -> impl Iterator<Item = ProtoEvent> + use<> {
        let bytes = self.encode();
        // the time tells different layouts apart, the upper bits rarely change
        let id = self.time as u32;
        let count = bytes.len().div_ceil(LAYOUT_PART_SIZE) as u8;
        (0..count).map(move |index| {
            let start = index as usize * LAYOUT_PART_SIZE;
            let part = &bytes[start..bytes.len().min(start + LAYOUT_PART_SIZE)];
            let mut data = [0; LAYOUT_PART_SIZE];
            data[..part.len()].copy_from_slice(part);
            ProtoEvent::Layout {
                id,
                index,
                count,
                data,
            }
        })
    }

    fn encode(&self) -> Vec<u8> {
        let others = &self.others[..self.others.len().min(MAX_LAYOUT_DEVICES as usize)];
        let mut bytes = Vec::new();
        bytes.extend(self.time.to_be_bytes());
        encode_place(&mut bytes, &self.sender);
        bytes.push(others.len() as u8);
        for LayoutDevice { id, place } in others {
            bytes.extend(id);
            encode_place(&mut bytes, place);
        }
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut reader = Reader {
            bytes,
            devices: 0,
            len: bytes.len(),
        };
        let time = u64::from_be_bytes(reader.take()?);
        let sender = reader.place()?;
        let [count] = reader.take()?;
        reader.devices = count;
        if count > MAX_LAYOUT_DEVICES {
            return Err(reader.error());
        }
        let others = (0..count)
            .map(|_| {
                Ok(LayoutDevice {
                    id: reader.take()?,
                    place: reader.place()?,
                })
            })
            .collect::<Result<_, ProtocolError>>()?;
        Ok(Self {
            time,
            sender,
            others,
        })
    }
}

fn encode_place(bytes: &mut Vec<u8>, LayoutPlace { pos, range, bounds }: &LayoutPlace) {
    bytes.push(*pos as u8);
    // exact, as adjacent ranges must not overlap
    bytes.extend(range.start().to_be_bytes());
    bytes.extend(range.end().to_be_bytes());
    for value in <[f64; 4]>::from(*bounds) {
        bytes.extend((value as f32).to_be_bytes());
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    devices: u8,
    len: usize,
}

impl Reader<'_> {
    fn error(&self) -> ProtocolError {
        ProtocolError::InvalidLayout {
            devices: self.devices,
            len: self.len,
        }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], ProtocolError> {
        let (&taken, rest) = self.bytes.split_first_chunk().ok_or_else(|| self.error())?;
        self.bytes = rest;
        Ok(taken)
    }

    fn place(&mut self) -> Result<LayoutPlace, ProtocolError> {
        let [pos] = self.take()?;
        let start = f64::from_be_bytes(self.take()?);
        let end = f64::from_be_bytes(self.take()?);
        let mut bounds = [0.; 4];
        for value in &mut bounds {
            *value = round_fraction(f32::from_be_bytes(self.take()?).into());
        }
        Ok(LayoutPlace {
            pos: pos.try_into()?,
            range: EdgeRange::new(start, end)?,
            bounds: bounds.try_into()?,
        })
    }
}

/// Collects the parts of a layout. Lost parts are filled in when it is repeated.
#[derive(Debug, Default)]
pub struct LayoutParts {
    id: u32,
    parts: Vec<Option<[u8; LAYOUT_PART_SIZE]>>,
}

impl LayoutParts {
    /// Returns the layout once it is complete. Other events are ignored.
    pub fn insert(&mut self, event: ProtoEvent) -> Option<Result<Layout, ProtocolError>> {
        let ProtoEvent::Layout {
            id,
            index,
            count,
            data,
        } = event
        else {
            return None;
        };
        if self.id != id || self.parts.len() != count as usize {
            self.id = id;
            self.parts = vec![None; count as usize];
        }
        *self.parts.get_mut(index as usize)? = Some(data);
        let parts: Vec<_> = self.parts.iter().copied().collect::<Option<_>>()?;
        self.parts.clear();
        Some(Layout::decode(&parts.concat()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_EVENT_SIZE;

    fn place(pos: Position, start: f64, end: f64) -> LayoutPlace {
        LayoutPlace {
            pos,
            range: EdgeRange::new(start, end).unwrap(),
            bounds: [-1.5, 0.25, 1.5, 0.75].try_into().unwrap(),
        }
    }

    fn layout(time: u64, others: u8) -> Layout {
        Layout {
            time,
            sender: place(Position::Top, -0.327023, 1. / 3.),
            others: (0..others)
                .map(|i| LayoutDevice {
                    id: [i; 16],
                    place: place(Position::Left, 0., 1. + f64::from(i)),
                })
                .collect(),
        }
    }

    /// as it is received
    fn send(event: ProtoEvent) -> ProtoEvent {
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        assert!(len <= MAX_EVENT_SIZE);
        buf.try_into().unwrap()
    }

    #[test]
    fn layouts_are_sent_in_parts() {
        for others in [0, 1, 2, MAX_LAYOUT_DEVICES] {
            let expected = layout(1_800_000_000_000, others);
            let mut parts = LayoutParts::default();
            let mut received: Vec<_> = expected
                .events()
                .filter_map(|event| parts.insert(send(event)))
                .collect();
            assert_eq!(received.len(), 1);
            assert_eq!(received.remove(0).unwrap(), expected);
        }
    }

    #[test]
    fn additional_devices_are_not_sent() {
        let mut parts = LayoutParts::default();
        let received = layout(1, MAX_LAYOUT_DEVICES + 1)
            .events()
            .find_map(|event| parts.insert(event));
        assert_eq!(received.unwrap().unwrap(), layout(1, MAX_LAYOUT_DEVICES));
    }

    #[test]
    fn lost_parts_are_filled_in_by_the_next_attempt() {
        let expected = layout(7, 2);
        let mut parts = LayoutParts::default();
        // the order can change as well
        let mut events: Vec<_> = expected.events().collect();
        events.reverse();
        let lost = events.remove(3);
        assert!(events.iter().all(|&e| parts.insert(e).is_none()));
        assert_eq!(parts.insert(lost).unwrap().unwrap(), expected);
    }

    #[test]
    fn parts_of_different_layouts_are_not_mixed() {
        let (old, new) = (layout(1, 1), layout(2, 1));
        let mut parts = LayoutParts::default();
        for event in old.events().skip(1) {
            assert!(parts.insert(event).is_none());
        }
        let received = new.events().find_map(|event| parts.insert(event));
        assert_eq!(received.unwrap().unwrap(), new);
    }

    #[test]
    fn invalid_layouts_are_rejected() {
        let valid = layout(1, 1).encode();
        assert!(Layout::decode(&valid).is_ok());
        assert!(Layout::decode(&valid[..valid.len() - 1]).is_err());
        assert!(Layout::decode(&[]).is_err());
        // time, pos, range, bounds, then the number of devices
        for (offset, bytes) in [
            (8, &[4u8][..]),
            (9, &f64::NAN.to_be_bytes()),
            (25, &f32::INFINITY.to_be_bytes()),
            (33, &0f32.to_be_bytes()),
            (41, &[MAX_LAYOUT_DEVICES + 1]),
        ] {
            let mut invalid = valid.clone();
            invalid[offset..offset + bytes.len()].copy_from_slice(bytes);
            assert!(Layout::decode(&invalid).is_err(), "{offset}");
        }
    }
}
