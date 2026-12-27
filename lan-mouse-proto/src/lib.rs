use input_event::{
    Event as InputEvent, KeyboardEvent, PointerEvent,
    geometry::{
        Display as DisplayGeometry, EdgeRange, InvalidBounds, InvalidEdgeRange, round_fraction,
    },
};
use num_enum::{IntoPrimitive, TryFromPrimitive, TryFromPrimitiveError};
use pastey::paste;
use std::{
    fmt::{Debug, Display, Formatter},
    mem::size_of,
};
use thiserror::Error;

mod clipboard;
mod layout;
pub use clipboard::{
    CLIPBOARD_RETRY_DELAY, ClipboardKind, ClipboardPart, ClipboardReceiver, ClipboardSender,
    MAX_CLIPBOARD_SIZE,
};
pub use layout::{Layout, LayoutDevice, LayoutParts, LayoutPlace, MAX_LAYOUT_DEVICES};

/// defines the maximum size an encoded event can take up
/// this is currently the pointer motion event
/// type: u8, time: u32, dx: f64, dy: f64
pub const MAX_EVENT_SIZE: usize = size_of::<u8>() + size_of::<u32>() + 2 * size_of::<f64>();

/// maximum number of displays a device can announce
pub const MAX_DISPLAYS: u8 = 16;

/// error type for protocol violations
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// event type does not exist
    #[error("invalid event id: `{0}`")]
    InvalidEventId(#[from] TryFromPrimitiveError<EventType>),
    /// position type does not exist
    #[error("invalid event id: `{0}`")]
    InvalidPosition(#[from] TryFromPrimitiveError<Position>),
    /// a position along a side must be between 0 and 1
    #[error("invalid edge fraction: `{0}`")]
    InvalidFraction(f64),
    /// a range must include a part of the side
    #[error(transparent)]
    InvalidRange(#[from] InvalidEdgeRange),
    /// a device must cover an area
    #[error(transparent)]
    InvalidBounds(#[from] InvalidBounds),
    /// a layout has too many devices or ends too early
    #[error("invalid layout of {devices} devices with {len} bytes")]
    InvalidLayout { devices: u8, len: usize },
    /// index is out of range
    #[error("invalid part {index} of {count}")]
    InvalidPart { index: u8, count: u8 },
    /// placement result does not exist
    #[error("invalid placement result: `{0}`")]
    InvalidPlacementResult(#[from] TryFromPrimitiveError<PlacementResult>),
    /// index is out of range, there are too many displays or the display is empty
    #[error("invalid display {index} of {count}: {display:?}")]
    InvalidDisplay {
        index: u8,
        count: u8,
        display: DisplayGeometry,
    },
    /// too large to be an event, see [`ClipboardPart::decode`]
    #[error("part of the clipboard is not an event")]
    ClipboardPartIsNoEvent,
    #[error("invalid clipboard action: `{0}`")]
    InvalidClipboardAction(#[from] TryFromPrimitiveError<ClipboardAction>),
    #[error("invalid part of the clipboard")]
    InvalidClipboardPart,
    /// it is empty or too large
    #[error("invalid size of the clipboard: {0} bytes")]
    InvalidClipboardSize(usize),
}

/// Position of a client
#[derive(Clone, Copy, Debug, Eq, PartialEq, TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum Position {
    Left,
    Right,
    Top,
    Bottom,
}

/// Response to a [`ProtoEvent::Placement`] or a [`Layout`]
#[derive(Clone, Copy, Debug, Eq, PartialEq, TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum PlacementResult {
    /// it was applied, or there already is a newer one
    Applied,
    /// another device is at this place, so the device kept its own placement
    Kept,
    /// the sender is not a client of this device
    Unknown,
}

/// What to do with the clipboard, see [`ProtoEvent::ClipboardRequest`]
#[derive(Clone, Copy, Debug, Eq, PartialEq, TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum ClipboardAction {
    /// don't send the current contents, unless it is copied again
    Remember,
    /// send the contents, if they changed
    Send,
}

impl Display for Position {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let pos = match self {
            Position::Left => "left",
            Position::Right => "right",
            Position::Top => "top",
            Position::Bottom => "bottom",
        };
        write!(f, "{pos}")
    }
}

/// main lan-mouse protocol event type
#[derive(Clone, Copy, Debug)]
pub enum ProtoEvent {
    /// notify a client that the cursor entered its region at the given position
    /// [`ProtoEvent::Ack`] with the same serial is used for synchronization between devices
    Enter(Position),
    /// notify a client that the cursor left its region
    /// [`ProtoEvent::Ack`] with the same serial is used for synchronization between devices
    Leave(u32),
    /// acknowledge of an [`ProtoEvent::Enter`] or [`ProtoEvent::Leave`] event
    Ack(u32),
    /// Input event
    Input(InputEvent),
    /// Ping event for tracking unresponsive clients.
    /// A client has to respond with [`ProtoEvent::Pong`].
    Ping,
    /// Response to [`ProtoEvent::Ping`], true if emulation is enabled / available
    Pong(bool),
    /// Build identification for the sending peer. Sent by the
    /// listen side once after the connection authenticates, and
    /// answered once by the connect side, so each end can
    /// display the peer's build hash and warn (soft) on mismatch.
    /// `commit` is the 8-byte ASCII short commit hash from
    /// `shadow_rs`'s `SHORT_COMMIT`.
    ///
    /// The connect side must never send this unprompted: the listen
    /// side of v0.11.0 drops the connection on unknown event types,
    /// while its connect side skips them.
    Hello { commit: [u8; 8] },
    /// Where the cursor entered, sent right before [`ProtoEvent::Enter`].
    /// `fraction` is the place along the side `pos` of the entered device,
    /// from 0 (top / left) to 1 (bottom / right).
    /// Old peers skip this and keep the cursor where it is.
    EnterAt { pos: Position, fraction: f64 },
    /// Where the cursor left the device, sent right before
    /// [`ProtoEvent::Leave`]. The side is known from entering it.
    LeaveAt { fraction: f64 },
    /// One of the `count` displays of the sending device.
    Display {
        index: u8,
        count: u8,
        display: DisplayGeometry,
    },
    /// The sender was arranged differently, relative to the receiver.
    /// `pos` and `range` are from the view of the receiver.
    /// The range is sent with reduced precision to not exceed [`MAX_EVENT_SIZE`],
    /// as older versions disconnect when receiving larger events.
    Placement {
        pos: Position,
        range: EdgeRange,
        /// when it was changed, in milliseconds. The latest change is used.
        time: u64,
    },
    /// Response to [`ProtoEvent::Placement`] with the same time.
    PlacementAck { time: u64, result: PlacementResult },
    /// One of the `count` parts of a [`Layout`], as it exceeds [`MAX_EVENT_SIZE`].
    /// Parts with the same id belong together, see [`LayoutParts`].
    Layout {
        id: u32,
        index: u8,
        count: u8,
        data: [u8; LAYOUT_PART_SIZE],
    },
    /// Response to a [`Layout`] with the same time.
    LayoutAck { time: u64, result: PlacementResult },
    /// Response to the [`ClipboardPart`] with this id and index. The receiver
    /// has all parts before `base`, and part `base + i` if bit `i` of
    /// `received` is set.
    ClipboardAck {
        id: u32,
        index: u32,
        base: u32,
        received: u64,
    },
    /// Asks the controlled device to do something with its clipboard.
    /// Repeated with the same id until there is a response.
    ClipboardRequest { id: u32, action: ClipboardAction },
    /// Response to [`ProtoEvent::ClipboardRequest`] with the same id.
    ClipboardRequestAck { id: u32 },
}

/// bytes of a layout that fit in one event
const LAYOUT_PART_SIZE: usize =
    MAX_EVENT_SIZE - size_of::<u8>() - size_of::<u32>() - 2 * size_of::<u8>();

impl Display for ProtoEvent {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtoEvent::Enter(s) => write!(f, "Enter({s})"),
            ProtoEvent::Leave(s) => write!(f, "Leave({s})"),
            ProtoEvent::Ack(s) => write!(f, "Ack({s})"),
            ProtoEvent::Input(e) => write!(f, "{e}"),
            ProtoEvent::Ping => write!(f, "ping"),
            ProtoEvent::Pong(alive) => {
                write!(
                    f,
                    "pong: {}",
                    if *alive { "alive" } else { "not available" }
                )
            }
            ProtoEvent::Hello { commit } => {
                let s = std::str::from_utf8(commit).unwrap_or("????????");
                write!(f, "Hello({s})")
            }
            ProtoEvent::EnterAt { pos, fraction } => write!(f, "EnterAt({pos}, {fraction:.3})"),
            ProtoEvent::LeaveAt { fraction } => write!(f, "LeaveAt({fraction:.3})"),
            ProtoEvent::Display {
                index,
                count,
                display,
            } => write!(f, "Display({index}/{count}, {display:?})"),
            ProtoEvent::Placement { pos, range, time } => {
                write!(f, "Placement({pos}, {range}, {time})")
            }
            ProtoEvent::PlacementAck { time, result } => {
                write!(f, "PlacementAck({time}, {result:?})")
            }
            ProtoEvent::Layout {
                id, index, count, ..
            } => write!(f, "Layout({id}, {index}/{count})"),
            ProtoEvent::LayoutAck { time, result } => write!(f, "LayoutAck({time}, {result:?})"),
            ProtoEvent::ClipboardAck {
                id,
                index,
                base,
                received,
            } => write!(f, "ClipboardAck({id}, {index}, {base}, {received:#x})"),
            ProtoEvent::ClipboardRequest { id, action } => {
                write!(f, "ClipboardRequest({id}, {action:?})")
            }
            ProtoEvent::ClipboardRequestAck { id } => write!(f, "ClipboardRequestAck({id})"),
        }
    }
}

#[derive(TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum EventType {
    PointerMotion,
    PointerButton,
    PointerAxis,
    PointerAxisValue120,
    KeyboardKey,
    KeyboardModifiers,
    Ping,
    Pong,
    Enter,
    Leave,
    Ack,
    Hello,
    EnterAt,
    LeaveAt,
    Display,
    Placement,
    PlacementAck,
    Layout,
    LayoutAck,
    /// not a [`ProtoEvent`], see [`ClipboardPart`]
    ClipboardPart,
    ClipboardAck,
    ClipboardRequest,
    ClipboardRequestAck,
}

impl ProtoEvent {
    fn event_type(&self) -> EventType {
        match self {
            ProtoEvent::Input(e) => match e {
                InputEvent::Pointer(p) => match p {
                    PointerEvent::Motion { .. } => EventType::PointerMotion,
                    PointerEvent::Button { .. } => EventType::PointerButton,
                    PointerEvent::Axis { .. } => EventType::PointerAxis,
                    PointerEvent::AxisDiscrete120 { .. } => EventType::PointerAxisValue120,
                },
                InputEvent::Keyboard(k) => match k {
                    KeyboardEvent::Key { .. } => EventType::KeyboardKey,
                    KeyboardEvent::Modifiers { .. } => EventType::KeyboardModifiers,
                },
            },
            ProtoEvent::Ping => EventType::Ping,
            ProtoEvent::Pong(_) => EventType::Pong,
            ProtoEvent::Enter(_) => EventType::Enter,
            ProtoEvent::Leave(_) => EventType::Leave,
            ProtoEvent::Ack(_) => EventType::Ack,
            ProtoEvent::Hello { .. } => EventType::Hello,
            ProtoEvent::EnterAt { .. } => EventType::EnterAt,
            ProtoEvent::LeaveAt { .. } => EventType::LeaveAt,
            ProtoEvent::Display { .. } => EventType::Display,
            ProtoEvent::Placement { .. } => EventType::Placement,
            ProtoEvent::PlacementAck { .. } => EventType::PlacementAck,
            ProtoEvent::Layout { .. } => EventType::Layout,
            ProtoEvent::LayoutAck { .. } => EventType::LayoutAck,
            ProtoEvent::ClipboardAck { .. } => EventType::ClipboardAck,
            ProtoEvent::ClipboardRequest { .. } => EventType::ClipboardRequest,
            ProtoEvent::ClipboardRequestAck { .. } => EventType::ClipboardRequestAck,
        }
    }
}

impl TryFrom<[u8; MAX_EVENT_SIZE]> for ProtoEvent {
    type Error = ProtocolError;

    fn try_from(buf: [u8; MAX_EVENT_SIZE]) -> Result<Self, Self::Error> {
        let mut buf = &buf[..];
        let event_type = decode_u8(&mut buf)?;
        match EventType::try_from(event_type)? {
            EventType::PointerMotion => {
                Ok(Self::Input(InputEvent::Pointer(PointerEvent::Motion {
                    time: decode_u32(&mut buf)?,
                    dx: decode_f64(&mut buf)?,
                    dy: decode_f64(&mut buf)?,
                })))
            }
            EventType::PointerButton => {
                Ok(Self::Input(InputEvent::Pointer(PointerEvent::Button {
                    time: decode_u32(&mut buf)?,
                    button: decode_u32(&mut buf)?,
                    state: decode_u32(&mut buf)?,
                })))
            }
            EventType::PointerAxis => Ok(Self::Input(InputEvent::Pointer(PointerEvent::Axis {
                time: decode_u32(&mut buf)?,
                axis: decode_u8(&mut buf)?,
                value: decode_f64(&mut buf)?,
            }))),
            EventType::PointerAxisValue120 => Ok(Self::Input(InputEvent::Pointer(
                PointerEvent::AxisDiscrete120 {
                    axis: decode_u8(&mut buf)?,
                    value: decode_i32(&mut buf)?,
                },
            ))),
            EventType::KeyboardKey => Ok(Self::Input(InputEvent::Keyboard(KeyboardEvent::Key {
                time: decode_u32(&mut buf)?,
                key: decode_u32(&mut buf)?,
                state: decode_u8(&mut buf)?,
            }))),
            EventType::KeyboardModifiers => Ok(Self::Input(InputEvent::Keyboard(
                KeyboardEvent::Modifiers {
                    depressed: decode_u32(&mut buf)?,
                    latched: decode_u32(&mut buf)?,
                    locked: decode_u32(&mut buf)?,
                    group: decode_u32(&mut buf)?,
                },
            ))),
            EventType::Ping => Ok(Self::Ping),
            EventType::Pong => Ok(Self::Pong(decode_u8(&mut buf)? != 0)),
            EventType::Enter => Ok(Self::Enter(decode_u8(&mut buf)?.try_into()?)),
            EventType::Leave => Ok(Self::Leave(decode_u32(&mut buf)?)),
            EventType::Ack => Ok(Self::Ack(decode_u32(&mut buf)?)),
            EventType::Hello => {
                let mut commit = [0u8; 8];
                for b in commit.iter_mut() {
                    *b = decode_u8(&mut buf)?;
                }
                Ok(Self::Hello { commit })
            }
            EventType::EnterAt => Ok(Self::EnterAt {
                pos: decode_u8(&mut buf)?.try_into()?,
                fraction: decode_fraction(&mut buf)?,
            }),
            EventType::LeaveAt => Ok(Self::LeaveAt {
                fraction: decode_fraction(&mut buf)?,
            }),
            EventType::Display => {
                let index = decode_u8(&mut buf)?;
                let count = decode_u8(&mut buf)?;
                let display = DisplayGeometry {
                    x: decode_i32(&mut buf)?,
                    y: decode_i32(&mut buf)?,
                    width: decode_u32(&mut buf)?,
                    height: decode_u32(&mut buf)?,
                };
                if count > MAX_DISPLAYS
                    || index >= count
                    || display.width == 0
                    || display.height == 0
                {
                    return Err(ProtocolError::InvalidDisplay {
                        index,
                        count,
                        display,
                    });
                }
                Ok(Self::Display {
                    index,
                    count,
                    display,
                })
            }
            EventType::Placement => Ok(Self::Placement {
                pos: decode_u8(&mut buf)?.try_into()?,
                range: EdgeRange::new(
                    round_fraction(decode_f32(&mut buf)?.into()),
                    round_fraction(decode_f32(&mut buf)?.into()),
                )?,
                time: decode_u64(&mut buf)?,
            }),
            EventType::PlacementAck => Ok(Self::PlacementAck {
                time: decode_u64(&mut buf)?,
                result: decode_u8(&mut buf)?.try_into()?,
            }),
            EventType::Layout => {
                let id = decode_u32(&mut buf)?;
                let index = decode_u8(&mut buf)?;
                let count = decode_u8(&mut buf)?;
                if index >= count {
                    return Err(ProtocolError::InvalidPart { index, count });
                }
                let mut data = [0; LAYOUT_PART_SIZE];
                data.copy_from_slice(buf);
                Ok(Self::Layout {
                    id,
                    index,
                    count,
                    data,
                })
            }
            EventType::LayoutAck => Ok(Self::LayoutAck {
                time: decode_u64(&mut buf)?,
                result: decode_u8(&mut buf)?.try_into()?,
            }),
            EventType::ClipboardPart => Err(ProtocolError::ClipboardPartIsNoEvent),
            EventType::ClipboardAck => Ok(Self::ClipboardAck {
                id: decode_u32(&mut buf)?,
                index: decode_u32(&mut buf)?,
                base: decode_u32(&mut buf)?,
                received: decode_u64(&mut buf)?,
            }),
            EventType::ClipboardRequest => Ok(Self::ClipboardRequest {
                id: decode_u32(&mut buf)?,
                action: decode_u8(&mut buf)?.try_into()?,
            }),
            EventType::ClipboardRequestAck => Ok(Self::ClipboardRequestAck {
                id: decode_u32(&mut buf)?,
            }),
        }
    }
}

impl From<ProtoEvent> for ([u8; MAX_EVENT_SIZE], usize) {
    fn from(event: ProtoEvent) -> Self {
        let mut buf = [0u8; MAX_EVENT_SIZE];
        let mut len = 0usize;
        {
            let mut buf = &mut buf[..];
            let buf = &mut buf;
            let len = &mut len;
            encode_u8(buf, len, event.event_type() as u8);
            match event {
                ProtoEvent::Input(event) => match event {
                    InputEvent::Pointer(p) => match p {
                        PointerEvent::Motion { time, dx, dy } => {
                            encode_u32(buf, len, time);
                            encode_f64(buf, len, dx);
                            encode_f64(buf, len, dy);
                        }
                        PointerEvent::Button {
                            time,
                            button,
                            state,
                        } => {
                            encode_u32(buf, len, time);
                            encode_u32(buf, len, button);
                            encode_u32(buf, len, state);
                        }
                        PointerEvent::Axis { time, axis, value } => {
                            encode_u32(buf, len, time);
                            encode_u8(buf, len, axis);
                            encode_f64(buf, len, value);
                        }
                        PointerEvent::AxisDiscrete120 { axis, value } => {
                            encode_u8(buf, len, axis);
                            encode_i32(buf, len, value);
                        }
                    },
                    InputEvent::Keyboard(k) => match k {
                        KeyboardEvent::Key { time, key, state } => {
                            encode_u32(buf, len, time);
                            encode_u32(buf, len, key);
                            encode_u8(buf, len, state);
                        }
                        KeyboardEvent::Modifiers {
                            depressed,
                            latched,
                            locked,
                            group,
                        } => {
                            encode_u32(buf, len, depressed);
                            encode_u32(buf, len, latched);
                            encode_u32(buf, len, locked);
                            encode_u32(buf, len, group);
                        }
                    },
                },
                ProtoEvent::Ping => {}
                ProtoEvent::Pong(alive) => encode_u8(buf, len, alive as u8),
                ProtoEvent::Enter(pos) => encode_u8(buf, len, pos as u8),
                ProtoEvent::Leave(serial) => encode_u32(buf, len, serial),
                ProtoEvent::Ack(serial) => encode_u32(buf, len, serial),
                ProtoEvent::Hello { commit } => {
                    for b in commit.iter() {
                        encode_u8(buf, len, *b);
                    }
                }
                ProtoEvent::EnterAt { pos, fraction } => {
                    encode_u8(buf, len, pos as u8);
                    encode_f64(buf, len, fraction);
                }
                ProtoEvent::LeaveAt { fraction } => encode_f64(buf, len, fraction),
                ProtoEvent::Display {
                    index,
                    count,
                    display,
                } => {
                    encode_u8(buf, len, index);
                    encode_u8(buf, len, count);
                    encode_i32(buf, len, display.x);
                    encode_i32(buf, len, display.y);
                    encode_u32(buf, len, display.width);
                    encode_u32(buf, len, display.height);
                }
                ProtoEvent::Placement { pos, range, time } => {
                    encode_u8(buf, len, pos as u8);
                    encode_f32(buf, len, range.start() as f32);
                    encode_f32(buf, len, range.end() as f32);
                    encode_u64(buf, len, time);
                }
                ProtoEvent::PlacementAck { time, result }
                | ProtoEvent::LayoutAck { time, result } => {
                    encode_u64(buf, len, time);
                    encode_u8(buf, len, result as u8);
                }
                ProtoEvent::Layout {
                    id,
                    index,
                    count,
                    data,
                } => {
                    encode_u32(buf, len, id);
                    encode_u8(buf, len, index);
                    encode_u8(buf, len, count);
                    for b in data {
                        encode_u8(buf, len, b);
                    }
                }
                ProtoEvent::ClipboardAck {
                    id,
                    index,
                    base,
                    received,
                } => {
                    encode_u32(buf, len, id);
                    encode_u32(buf, len, index);
                    encode_u32(buf, len, base);
                    encode_u64(buf, len, received);
                }
                ProtoEvent::ClipboardRequest { id, action } => {
                    encode_u32(buf, len, id);
                    encode_u8(buf, len, action as u8);
                }
                ProtoEvent::ClipboardRequestAck { id } => encode_u32(buf, len, id),
            }
        }
        (buf, len)
    }
}

macro_rules! decode_impl {
    ($t:ty) => {
        paste! {
            fn [<decode_ $t>](data: &mut &[u8]) -> Result<$t, ProtocolError> {
                let (int_bytes, rest) = data.split_at(size_of::<$t>());
                *data = rest;
                Ok($t::from_be_bytes(int_bytes.try_into().unwrap()))
            }
        }
    };
}

decode_impl!(u8);
decode_impl!(u32);
decode_impl!(i32);
decode_impl!(u64);
decode_impl!(f32);
decode_impl!(f64);

fn decode_fraction(data: &mut &[u8]) -> Result<f64, ProtocolError> {
    let fraction = decode_f64(data)?;
    // also rejects NaN
    if (0. ..=1.).contains(&fraction) {
        Ok(fraction)
    } else {
        Err(ProtocolError::InvalidFraction(fraction))
    }
}

macro_rules! encode_impl {
    ($t:ty) => {
        paste! {
            fn [<encode_ $t>](buf: &mut &mut [u8], amt: &mut usize, n: $t) {
                let src = n.to_be_bytes();
                let data = std::mem::take(buf);
                let (int_bytes, rest) = data.split_at_mut(size_of::<$t>());
                int_bytes.copy_from_slice(&src);
                *amt += size_of::<$t>();
                *buf = rest
            }
        }
    };
}

encode_impl!(u8);
encode_impl!(u32);
encode_impl!(i32);
encode_impl!(u64);
encode_impl!(f32);
encode_impl!(f64);

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: DisplayGeometry = DisplayGeometry {
        x: -1920,
        y: 200,
        width: 1920,
        height: 1080,
    };

    fn encode(event: ProtoEvent) -> ([u8; MAX_EVENT_SIZE], usize) {
        event.into()
    }

    fn display(index: u8, count: u8, display: DisplayGeometry) -> ProtoEvent {
        ProtoEvent::Display {
            index,
            count,
            display,
        }
    }

    #[test]
    fn enter_at_round_trip() {
        let (buf, len) = encode(ProtoEvent::EnterAt {
            pos: Position::Bottom,
            fraction: 0.25,
        });
        assert_eq!(len, 10);
        assert!(matches!(
            buf.try_into(),
            Ok(ProtoEvent::EnterAt {
                pos: Position::Bottom,
                fraction: 0.25
            })
        ));
    }

    #[test]
    fn leave_at_round_trip() {
        let (buf, len) = encode(ProtoEvent::LeaveAt { fraction: 1. });
        assert_eq!(len, 9);
        assert!(matches!(
            buf.try_into(),
            Ok(ProtoEvent::LeaveAt { fraction: 1. })
        ));
    }

    #[test]
    fn display_round_trip() {
        let (buf, len) = encode(display(1, 2, DISPLAY));
        assert_eq!(len, 19);
        assert!(matches!(
            buf.try_into(),
            Ok(ProtoEvent::Display {
                index: 1,
                count: 2,
                display: DISPLAY
            })
        ));
    }

    #[test]
    fn invalid_fractions_are_rejected() {
        for fraction in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            let (buf, _) = encode(ProtoEvent::LeaveAt { fraction });
            assert!(ProtoEvent::try_from(buf).is_err(), "{fraction}");
        }
    }

    #[test]
    fn invalid_displays_are_rejected() {
        let empty = DisplayGeometry {
            width: 0,
            ..DISPLAY
        };
        for event in [
            display(0, 0, DISPLAY),
            display(2, 2, DISPLAY),
            display(0, MAX_DISPLAYS + 1, DISPLAY),
            display(0, 1, empty),
        ] {
            let (buf, _) = encode(event);
            assert!(ProtoEvent::try_from(buf).is_err(), "{event}");
        }
    }

    #[test]
    fn placement_round_trip() {
        for (start, end) in [(0., 1.), (0.1, 0.8), (-0.327023, 0.413718), (0., 1.481481)] {
            let expected = EdgeRange::new(start, end).unwrap();
            let (buf, len) = encode(ProtoEvent::Placement {
                pos: Position::Top,
                range: expected,
                time: u64::MAX - 1,
            });
            assert_eq!(len, 18);
            let Ok(ProtoEvent::Placement { pos, range, time }) = buf.try_into() else {
                panic!("not a placement");
            };
            assert!(matches!(pos, Position::Top));
            assert_eq!((range, time), (expected, u64::MAX - 1));
        }
    }

    #[test]
    fn placement_ack_round_trip() {
        use PlacementResult::*;
        for expected in [Applied, Kept, Unknown] {
            let (mut buf, len) = encode(ProtoEvent::PlacementAck {
                time: 5,
                result: expected,
            });
            assert_eq!(len, 10);
            assert!(matches!(
                buf.try_into(),
                Ok(ProtoEvent::PlacementAck { time: 5, result }) if result == expected
            ));
            buf[9] = 3;
            assert!(ProtoEvent::try_from(buf).is_err());
        }
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        let (valid, _) = encode(ProtoEvent::Placement {
            pos: Position::Left,
            range: EdgeRange::FULL,
            time: 1,
        });
        for (start, end) in [(0.5, 0.5), (1., 2.), (f32::NAN, 1.), (0., f32::INFINITY)] {
            let mut buf = valid;
            buf[2..6].copy_from_slice(&f32::to_be_bytes(start));
            buf[6..10].copy_from_slice(&f32::to_be_bytes(end));
            assert!(ProtoEvent::try_from(buf).is_err(), "{start} {end}");
        }
    }

    /// ids must stay the same to be understood by older versions
    #[test]
    fn event_ids_are_stable() {
        for (event, id) in [
            (ProtoEvent::Ping, 6),
            (ProtoEvent::Pong(true), 7),
            (ProtoEvent::Enter(Position::Left), 8),
            (ProtoEvent::Leave(0), 9),
            (ProtoEvent::Ack(0), 10),
            (ProtoEvent::Hello { commit: [0; 8] }, 11),
            (ProtoEvent::LeaveAt { fraction: 0. }, 13),
            (display(0, 1, DISPLAY), 14),
            (
                ProtoEvent::Placement {
                    pos: Position::Left,
                    range: EdgeRange::FULL,
                    time: 0,
                },
                15,
            ),
            (
                ProtoEvent::PlacementAck {
                    time: 0,
                    result: PlacementResult::Applied,
                },
                16,
            ),
            (
                ProtoEvent::Layout {
                    id: 0,
                    index: 0,
                    count: 1,
                    data: Default::default(),
                },
                17,
            ),
            (
                ProtoEvent::LayoutAck {
                    time: 0,
                    result: PlacementResult::Applied,
                },
                18,
            ),
            (
                ProtoEvent::ClipboardAck {
                    id: 0,
                    index: 0,
                    base: 0,
                    received: 0,
                },
                20,
            ),
            (
                ProtoEvent::ClipboardRequest {
                    id: 0,
                    action: ClipboardAction::Send,
                },
                21,
            ),
            (ProtoEvent::ClipboardRequestAck { id: 0 }, 22),
        ] {
            assert_eq!(encode(event).0[0], id, "{event}");
        }
        assert_eq!(EventType::ClipboardPart as u8, 19);
    }
}
