//! How the devices are arranged from the view of each of them.
//!
//! The device that is arranged calculates the views of all others, so that
//! they match. See "Keeping the arrangement in sync" in DOC.md.

use lan_mouse_ipc::{Bounds, DisplayGeometry, EdgeRange, Position, round_fraction, side_span};

/// used for devices that never reported their displays
const UNKNOWN: [DisplayGeometry; 1] = [DisplayGeometry {
    x: 0,
    y: 0,
    width: 1920,
    height: 1080,
}];

const SIDES: [Position; 4] = [
    Position::Left,
    Position::Right,
    Position::Top,
    Position::Bottom,
];

/// Part of the shorter side that has to stay in contact, as when dragging a
/// device in the window.
const MIN_CONTACT: f64 = 0.1;

/// Where a device is, from the view of another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) pos: Position,
    pub(crate) range: EdgeRange,
    /// Where it really is. That can be somewhere else, if the devices don't
    /// touch each other or if there is another device between them.
    pub(crate) bounds: Bounds,
}

/// A client of this device.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Client<'a> {
    pub(crate) pos: Position,
    pub(crate) range: EdgeRange,
    /// `None` if it is next to this device, at `range`
    pub(crate) bounds: Option<Bounds>,
    pub(crate) displays: &'a [DisplayGeometry],
}

/// The arrangement from the view of a client.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct View {
    /// place of this device
    pub(crate) local: Place,
    /// Places of the other clients, by their index. Those without a free place
    /// are missing.
    pub(crate) others: Vec<(usize, Place)>,
}

/// The arrangement from the view of the client with the given index.
///
/// Devices that touch each other get matching places on both of them. All
/// others get the closest place that is free, as the cursor can't cross
/// otherwise. That isn't necessarily the opposite one on the other device.
///
/// `None` if the displays of this device are not known.
pub(crate) fn view(local: &[DisplayGeometry], clients: &[Client], index: usize) -> Option<View> {
    let local = Device {
        rect: Rect::enclosing(local)?,
        displays: local,
    };
    let receiver = clients.get(index)?;
    let viewer = local.client(receiver)?;

    // those that touch it come first, as the others can be anywhere
    let others = clients.iter().enumerate().filter(|(i, _)| *i != index);
    let mut devices: Vec<_> = others
        .map(|(i, client)| Some((Some(i), local.client(client)?)))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .chain([(None, local)])
        .filter_map(|(i, device)| {
            let contact = closest_contact(&viewer, &device, &[])?;
            Some((contact.distance, i, device))
        })
        .collect();
    devices.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mirrored = (receiver.pos.opposite(), receiver.range.mirrored());
    let mut occupied = vec![];
    let mut local_place = None;
    let mut others = vec![];
    if receiver.bounds.is_none() {
        // exactly where it was placed, even if there is hardly any contact
        occupied.push(mirrored);
        let (pos, range) = mirrored;
        let bounds = local.rect.to_bounds(&viewer.rect)?;
        local_place = Some(Place { pos, range, bounds });
    }
    for (_, index, device) in &devices {
        if index.is_none() && local_place.is_some() {
            continue;
        }
        let Some(Contact { pos, mut range, .. }) = closest_contact(&viewer, device, &occupied)
        else {
            continue;
        };
        if index.is_none() && pos == mirrored.0 && is_close(range, mirrored.1) {
            // not affected by rounding
            range = mirrored.1;
        }
        let Some(range) = trimmed(range, pos, &occupied) else {
            continue;
        };
        occupied.push((pos, range));
        let bounds = device.rect.to_bounds(&viewer.rect)?;
        let place = Place { pos, range, bounds };
        match index {
            Some(index) => others.push((*index, place)),
            None => local_place = Some(place),
        }
    }
    Some(View {
        local: local_place?,
        others,
    })
}

/// Where a client really is after it was moved to `range`, if it was at `client`
/// before. It keeps its size, so that others still touch it.
///
/// `None` if that is the same as without knowing `bounds`.
pub(crate) fn moved(
    local: &[DisplayGeometry],
    client: Client,
    pos: Position,
    range: EdgeRange,
) -> Option<Bounds> {
    let local = Device {
        rect: Rect::enclosing(local)?,
        displays: local,
    };
    let before = Rect::from_bounds(client.bounds?, &local.rect);
    // turning it would change its size
    let across =
        (is_vertical(pos) == is_vertical(client.pos)).then_some(match is_vertical(pos) {
            true => before.width,
            false => before.height,
        })?;
    adjacent(&local, known(client.displays), pos, range, Some(across))?.to_bounds(&local.rect)
}

fn known(displays: &[DisplayGeometry]) -> &[DisplayGeometry] {
    match Rect::enclosing(displays) {
        Some(_) => displays,
        None => &UNKNOWN,
    }
}

/// the sides at the left and right are vertical
fn is_vertical(pos: Position) -> bool {
    matches!(pos, Position::Left | Position::Right)
}

/// in logical pixels of this device
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Rect {
    /// the area of all displays, `None` if there are none
    fn enclosing(displays: &[DisplayGeometry]) -> Option<Self> {
        let displays = displays.iter().filter(|d| d.width > 0 && d.height > 0);
        let (left, top, right, bottom) = displays
            .map(|d| {
                let (x, y) = (f64::from(d.x), f64::from(d.y));
                (x, y, x + f64::from(d.width), y + f64::from(d.height))
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))?;
        Some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    fn from_bounds(bounds: Bounds, reference: &Self) -> Self {
        let [x, y, width, height] = bounds.into();
        Self {
            x: reference.x + x * reference.width,
            y: reference.y + y * reference.height,
            width: width * reference.width,
            height: height * reference.height,
        }
    }

    fn to_bounds(self, reference: &Self) -> Option<Bounds> {
        let bounds = [
            (self.x - reference.x) / reference.width,
            (self.y - reference.y) / reference.height,
            self.width / reference.width,
            self.height / reference.height,
        ];
        bounds.map(round_fraction).try_into().ok()
    }

    /// coordinate of a side, perpendicular to it
    fn edge(&self, pos: Position) -> f64 {
        match pos {
            Position::Left => self.x,
            Position::Right => self.x + self.width,
            Position::Top => self.y,
            Position::Bottom => self.y + self.height,
        }
    }

    /// start and length along the given side
    fn along(&self, pos: Position) -> (f64, f64) {
        match is_vertical(pos) {
            true => (self.y, self.height),
            false => (self.x, self.width),
        }
    }
}

#[derive(Clone, Copy)]
struct Device<'a> {
    rect: Rect,
    /// never empty
    displays: &'a [DisplayGeometry],
}

impl Device<'_> {
    /// a client of this device
    fn client<'a>(&self, client: &Client<'a>) -> Option<Device<'a>> {
        let displays = known(client.displays);
        let rect = match client.bounds {
            Some(bounds) => Rect::from_bounds(bounds, &self.rect),
            None => adjacent(self, displays, client.pos, client.range, None)?,
        };
        Some(Device { rect, displays })
    }

    /// Start and length of a side. Shorter than the device, if not all of its
    /// displays touch that side.
    fn side(&self, pos: Position) -> Option<(f64, f64)> {
        let (offset, length) = side_part(self.displays, pos)?;
        let (start, scale) = self.rect.along(pos);
        Some((start + offset * scale, length * scale))
    }
}

/// start and length of a side, in relation to the size of all displays
fn side_part(displays: &[DisplayGeometry], pos: Position) -> Option<(f64, f64)> {
    let (start, end) = side_span(displays, pos)?;
    let (origin, length) = Rect::enclosing(displays)?.along(pos);
    Some(((start - origin) / length, (end - start) / length))
}

/// The area of a device whose side touches the given range.
///
/// Along the side, its size is given by the range. `across` is the size in the
/// other direction, by default it is only scaled if the device gets smaller.
fn adjacent(
    local: &Device,
    displays: &[DisplayGeometry],
    pos: Position,
    range: EdgeRange,
    across: Option<f64>,
) -> Option<Rect> {
    let (side_start, side_length) = local.side(pos)?;
    let (offset, part) = side_part(displays, pos.opposite())?;
    let size = Rect::enclosing(displays)?;

    let length = (range.end() - range.start()) * side_length / part;
    let start = side_start + range.start() * side_length - offset * length;
    let scale = (length / size.along(pos).1).min(1.);
    let across = across.unwrap_or(
        scale
            * if is_vertical(pos) {
                size.width
            } else {
                size.height
            },
    );
    let edge = local.rect.edge(pos);
    let near = match pos {
        Position::Left | Position::Top => edge - across,
        Position::Right | Position::Bottom => edge,
    };
    Some(match is_vertical(pos) {
        true => Rect {
            x: near,
            y: start,
            width: across,
            height: length,
        },
        false => Rect {
            x: start,
            y: near,
            width: length,
            height: across,
        },
    })
}

/// where the cursor crosses between two devices
struct Contact {
    /// side of the first device
    pos: Position,
    range: EdgeRange,
    /// how far the second device had to be moved, 0 if they touch each other
    distance: f64,
}

/// Where the second device would have to be moved to touch the first one, at a
/// place that is not occupied.
fn closest_contact(a: &Device, b: &Device, occupied: &[(Position, EdgeRange)]) -> Option<Contact> {
    SIDES
        .into_iter()
        .filter_map(|pos| {
            let (a_start, a_length) = a.side(pos)?;
            let (b_start, b_length) = b.side(pos.opposite())?;
            // everything in relation to the side of `a`
            let length = b_length / a_length;
            let start = (b_start - a_start) / a_length;

            // the parts where `b` can't start
            let blocked: Vec<_> = occupied
                .iter()
                .filter(|(other, _)| *other == pos)
                .map(|(_, r)| (r.start() - length, r.end()))
                .collect();
            let contact = MIN_CONTACT * length.min(1.);
            let (min, max) = (contact - length, 1. - contact);
            let start_free = blocked
                .iter()
                .flat_map(|&(from, to)| [from, to])
                .chain([start.clamp(min, max)])
                .filter(|s| (min - TOLERANCE..=max + TOLERANCE).contains(s))
                .filter(|&s| {
                    let is_free = |&(from, to)| s <= from + TOLERANCE || to <= s + TOLERANCE;
                    blocked.iter().all(is_free)
                })
                .min_by(|x, y| (x - start).abs().total_cmp(&(y - start).abs()))?;

            let end = round_fraction(start_free + length);
            let range = EdgeRange::new(round_fraction(start_free), end).ok()?;
            let along = (start_free - start) * a_length;
            let across = b.rect.edge(pos.opposite()) - a.rect.edge(pos);
            Some(Contact {
                pos,
                range,
                distance: along.hypot(across),
            })
        })
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}

fn is_close(a: EdgeRange, b: EdgeRange) -> bool {
    // relative, as the ranges of larger devices are less precise
    let tolerance = 1e-3 * (a.end() - a.start());
    (a.start() - b.start()).abs() < tolerance && (a.end() - b.end()).abs() < tolerance
}

/// far below a pixel, but more than what is lost by rounding
const TOLERANCE: f64 = 1e-5;

/// Rounding must not make adjacent ranges overlap.
fn trimmed(
    range: EdgeRange,
    pos: Position,
    occupied: &[(Position, EdgeRange)],
) -> Option<EdgeRange> {
    let (mut start, mut end) = (range.start(), range.end());
    for (_, other) in occupied.iter().filter(|(p, _)| *p == pos) {
        if start < other.end() && other.start() < end {
            // the smaller of both overlaps is the one caused by rounding
            if other.end() - start < end - other.start() {
                start = other.end();
            } else {
                end = other.start();
            }
        }
    }
    EdgeRange::new(start, end).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Position::*;

    const fn display(x: i32, y: i32, width: u32, height: u32) -> DisplayGeometry {
        DisplayGeometry {
            x,
            y,
            width,
            height,
        }
    }

    const FULL_HD: &[DisplayGeometry] = &[display(0, 0, 1920, 1080)];

    fn range(start: f64, end: f64) -> EdgeRange {
        EdgeRange::new(start, end).unwrap()
    }

    fn client(pos: Position, range: EdgeRange, displays: &[DisplayGeometry]) -> Client<'_> {
        Client {
            pos,
            range,
            bounds: None,
            displays,
        }
    }

    fn view(local: &[DisplayGeometry], clients: &[Client], index: usize) -> View {
        super::view(local, clients, index).unwrap()
    }

    #[test]
    fn devices_in_a_corner_are_next_to_each_other() {
        // as on the screens of a Mac with a laptop below and a computer at the right
        let clients = [
            client(Bottom, range(0.5, 1.), FULL_HD),
            client(Right, EdgeRange::FULL, FULL_HD),
        ];
        let laptop = view(FULL_HD, &clients, 0);
        assert_eq!(
            (laptop.local.pos, laptop.local.range),
            (Top, range(-1., 1.))
        );
        let (_, computer) = laptop.others[0];
        assert_eq!((computer.pos, computer.range), (Right, range(-1.9, 0.1)));
        assert_eq!(computer.bounds, [1., -2., 2., 2.].try_into().unwrap());

        // the entire left side of the computer belongs to the Mac
        let computer = view(FULL_HD, &clients, 1);
        assert_eq!(
            (computer.local.pos, computer.local.range),
            (Left, EdgeRange::FULL)
        );
        let (_, laptop) = computer.others[0];
        assert_eq!((laptop.pos, laptop.range), (Bottom, range(-0.45, 0.05)));
    }

    #[test]
    fn devices_on_the_same_side_touch_each_other() {
        let clients = [
            client(Left, range(0., 0.5), FULL_HD),
            client(Left, range(0.5, 1.), FULL_HD),
        ];
        for (index, pos) in [(0, Bottom), (1, Top)] {
            let (_, other) = view(FULL_HD, &clients, index).others[0];
            assert_eq!((other.pos, other.range), (pos, EdgeRange::FULL));
        }
    }

    #[test]
    fn separated_devices_get_a_free_place() {
        let clients = [
            client(Left, EdgeRange::FULL, FULL_HD),
            client(Right, EdgeRange::FULL, FULL_HD),
        ];
        for (index, x) in [(0, 2.), (1, -2.)] {
            let view = view(FULL_HD, &clients, index);
            let (_, other) = view.others[0];
            assert_eq!(other.bounds, [x, 0., 1., 1.].try_into().unwrap());
            // the closest side belongs to this device
            assert_ne!(other.pos, view.local.pos);
        }
    }

    #[test]
    fn only_the_displays_at_a_side_count() {
        // the second display is lower, and the only one at the right
        let displays = [display(0, 0, 1000, 1000), display(1000, 500, 1000, 1000)];
        let clients = [
            client(Right, range(0., 1.), &displays),
            client(Bottom, range(0., 1.), FULL_HD),
        ];
        let view = view(&displays, &clients, 0);
        // from 500 to 1500 at the right, but only the first display of the
        // client is at its left side
        assert_eq!(
            view.local.bounds,
            [-1., -1. / 3., 1., 1.]
                .map(round_fraction)
                .try_into()
                .unwrap()
        );
    }

    #[test]
    fn unknown_displays() {
        let empty = [display(0, 0, 0, 0)];
        let clients = [
            client(Left, EdgeRange::FULL, &[]),
            client(Top, EdgeRange::FULL, &empty),
        ];
        assert_eq!(super::view(&[], &clients, 0), None);
        assert_eq!(view(FULL_HD, &clients, 0).others.len(), 1);
    }

    #[test]
    fn moved_devices_keep_their_size() {
        let before = Client {
            bounds: Some([1., 0., 3., 1.].try_into().unwrap()),
            ..client(Right, EdgeRange::FULL, FULL_HD)
        };
        assert_eq!(
            moved(FULL_HD, before, Right, range(0.25, 1.25)),
            Some([1., 0.25, 3., 1.].try_into().unwrap())
        );
        assert_eq!(
            moved(FULL_HD, before, Left, EdgeRange::FULL),
            Some([-3., 0., 3., 1.].try_into().unwrap())
        );
        // calculated from the displays again
        assert_eq!(moved(FULL_HD, before, Top, EdgeRange::FULL), None);
        let unknown = client(Right, EdgeRange::FULL, FULL_HD);
        assert_eq!(moved(FULL_HD, unknown, Left, EdgeRange::FULL), None);
    }
}
