use input_event::{
    Event as InputEvent, KeyboardEvent, PointerEvent, geometry::Display as DisplayGeometry,
};
use num_enum::{IntoPrimitive, TryFromPrimitive, TryFromPrimitiveError};
use paste::paste;
use std::{
    fmt::{Debug, Display, Formatter},
    mem::size_of,
};
use thiserror::Error;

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
    /// index is out of range, there are too many displays or the display is empty
    #[error("invalid display {index} of {count}: {display:?}")]
    InvalidDisplay {
        index: u8,
        count: u8,
        display: DisplayGeometry,
    },
}

/// Position of a client
#[derive(Clone, Copy, Debug, TryFromPrimitive, IntoPrimitive)]
#[repr(u8)]
pub enum Position {
    Left,
    Right,
    Top,
    Bottom,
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
    /// connect side once after the connection authenticates, and
    /// echoed back by the listen side in reply, so each end can
    /// display the peer's build hash and warn (soft) on mismatch.
    /// `commit` is the 8-byte ASCII short commit hash from
    /// `shadow_rs`'s `SHORT_COMMIT`. Old peers that don't
    /// recognize the event type silently skip it per the
    /// forward-compat handling in the receive loop.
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
}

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
        ] {
            assert_eq!(encode(event).0[0], id, "{event}");
        }
    }
}
