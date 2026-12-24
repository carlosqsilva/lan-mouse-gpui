//! Where devices are shown next to the displays of this computer, and which
//! part of a side a dragged device gets.
//!
//! Coordinates are logical pixels, relative to the primary display.

use lan_mouse_ipc::{
    Bounds, DisplayGeometry, EdgeRange, PRECISION, Position, round_fraction, side_span,
};

/// shown for devices that never reported their displays
const UNKNOWN: DisplayGeometry = DisplayGeometry {
    x: 0,
    y: 0,
    width: 1920,
    height: 1080,
};

const SIDES: [Position; 4] = [
    Position::Left,
    Position::Right,
    Position::Top,
    Position::Bottom,
];

/// Part of the shorter length (side or device) that has to stay in contact.
const MIN_CONTACT: f64 = 0.1;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }

    fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: self.right().max(other.right()) - x,
            height: self.bottom().max(other.bottom()) - y,
        }
    }

    /// smallest rectangle containing all others
    pub fn enclosing(rects: impl IntoIterator<Item = Self>) -> Option<Self> {
        rects.into_iter().reduce(Self::union)
    }

    /// larger by the given distances on each side
    fn expanded(&self, x: f64, y: f64) -> Self {
        Self {
            x: self.x - x,
            y: self.y - y,
            width: self.width + 2. * x,
            height: self.height + 2. * y,
        }
    }

    fn distance(&self, other: &Self) -> f64 {
        let (a, b) = (self.center(), other.center());
        (a.0 - b.0).hypot(a.1 - b.1)
    }
}

impl From<&DisplayGeometry> for Rect {
    fn from(display: &DisplayGeometry) -> Self {
        Self {
            x: display.x.into(),
            y: display.y.into(),
            width: display.width.into(),
            height: display.height.into(),
        }
    }
}

/// a device next to the displays of this computer
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub bounds: Rect,
    /// its displays, relative to the origin of `bounds`
    pub displays: Vec<Rect>,
}

impl Block {
    /// `device` must not be empty
    fn new(device: &[DisplayGeometry], area: Rect) -> Self {
        let device_bounds = bounds(device);
        let scale_x = area.width / device_bounds.width;
        let scale_y = area.height / device_bounds.height;
        let displays = device.iter().map(Rect::from).map(|d| Rect {
            x: (d.x - device_bounds.x) * scale_x,
            y: (d.y - device_bounds.y) * scale_y,
            width: d.width * scale_x,
            height: d.height * scale_y,
        });
        Self {
            bounds: area,
            displays: displays.collect(),
        }
    }
}

/// where a device is, see [`lan_mouse_ipc::ClientConfig`]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub pos: Position,
    pub range: EdgeRange,
}

/// The displays without empty ones, or a placeholder if there are none.
fn or_unknown(displays: &[DisplayGeometry]) -> Vec<DisplayGeometry> {
    let displays: Vec<_> = displays
        .iter()
        .filter(|d| d.width > 0 && d.height > 0)
        .copied()
        .collect();
    match displays.is_empty() {
        true => vec![UNKNOWN],
        false => displays,
    }
}

fn bounds(displays: &[DisplayGeometry]) -> Rect {
    Rect::enclosing(displays.iter().map(Rect::from)).unwrap_or_default()
}

/// size of a device in relation to the displays of this computer
pub fn natural_size(device: &[DisplayGeometry]) -> (f64, f64) {
    let bounds = bounds(&or_unknown(device));
    (bounds.width, bounds.height)
}

/// A device at the given place.
///
/// Its adjacent side covers exactly the range, because that is where the cursor
/// crosses. For this, the device is scaled if necessary.
///
/// `None` if the displays of this computer are not known.
pub fn block(
    local: &[DisplayGeometry],
    device: &[DisplayGeometry],
    Placement { pos, range }: Placement,
) -> Option<Block> {
    let device = or_unknown(device);
    let (local_start, local_end) = side_span(local, pos)?;
    let (start, end) = side_span(&device, pos.opposite())?;
    let local_length = local_end - local_start;
    let along_scale = (range.end() - range.start()) * local_length / (end - start);
    // a device along several displays would get huge otherwise
    let across_scale = along_scale.min(1.);
    let vertical = matches!(pos, Position::Left | Position::Right);
    let (scale_x, scale_y) = match vertical {
        true => (across_scale, along_scale),
        false => (along_scale, across_scale),
    };

    let (local, device_bounds) = (bounds(local), bounds(&device));
    let (width, height) = (
        device_bounds.width * scale_x,
        device_bounds.height * scale_y,
    );
    let along = local_start + range.start() * local_length;
    let (x, y) = match pos {
        Position::Left => (local.x - width, along),
        Position::Right => (local.right(), along),
        Position::Top => (along, local.y - height),
        Position::Bottom => (along, local.bottom()),
    };
    // the adjacent side may be shorter than the device
    let (x, y) = match vertical {
        true => (x, y - (start - device_bounds.y) * scale_y),
        false => (x - (start - device_bounds.x) * scale_x, y),
    };
    let area = Rect {
        x,
        y,
        width,
        height,
    };
    Some(Block::new(&device, area))
}

/// A device where it really is. If it doesn't touch this computer, that isn't
/// where the cursor crosses, but it would be shown on top of others there.
///
/// `None` if the displays of this computer are not known.
pub fn block_at(
    local: &[DisplayGeometry],
    device: &[DisplayGeometry],
    place: Bounds,
) -> Option<Block> {
    let local = Rect::enclosing(local.iter().map(Rect::from))?;
    let [x, y, width, height] = place.into();
    let area = Rect {
        x: local.x + x * local.width,
        y: local.y + y * local.height,
        width: width * local.width,
        height: height * local.height,
    };
    Some(Block::new(&or_unknown(device), area))
}

/// Where a device goes if it is dropped with its top left corner at `origin`.
///
/// `others` are the places that are already occupied. Ends closer than `snap`
/// are aligned with the side and with other devices.
///
/// `None` if there is no free space on the closest side.
pub fn drop_target(
    local: &[DisplayGeometry],
    others: &[Placement],
    device: &[DisplayGeometry],
    origin: (f64, f64),
    snap: f64,
) -> Option<Placement> {
    let device = or_unknown(device);
    let (width, height) = natural_size(&device);
    let dragged = Rect {
        x: origin.0,
        y: origin.1,
        width,
        height,
    };
    let (_, slot) = SIDES
        .into_iter()
        .filter_map(|pos| {
            let slot = Slot::new(local, &device, pos, origin)?;
            let block = block(local, &device, slot.placement(slot.dragged, &[])?)?;
            Some((block.bounds.distance(&dragged), slot))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))?;

    let others: Vec<_> = others
        .iter()
        .filter(|other| other.pos == slot.pos)
        .map(|other| other.range)
        .collect();
    let start = slot.free_start(&others, snap)?;
    slot.placement(start, &others)
}

/// A device that is moved along a side.
struct Slot {
    pos: Position,
    /// ends of the side
    start: f64,
    end: f64,
    /// length of the adjacent side of the device
    length: f64,
    /// where the device is dragged to, such that it is still in contact
    dragged: f64,
}

impl Slot {
    fn new(
        local: &[DisplayGeometry],
        device: &[DisplayGeometry],
        pos: Position,
        origin: (f64, f64),
    ) -> Option<Self> {
        let (start, end) = side_span(local, pos)?;
        let (device_start, device_end) = side_span(device, pos.opposite())?;
        let device_bounds = bounds(device);
        let dragged = match pos {
            Position::Left | Position::Right => origin.1 + device_start - device_bounds.y,
            Position::Top | Position::Bottom => origin.0 + device_start - device_bounds.x,
        };
        let mut slot = Self {
            pos,
            start,
            end,
            length: device_end - device_start,
            dragged,
        };
        let (min, max) = slot.limits();
        slot.dragged = dragged.clamp(min, max);
        Some(slot)
    }

    /// first and last possible start of the device
    fn limits(&self) -> (f64, f64) {
        let contact = MIN_CONTACT * self.length.min(self.end - self.start);
        (self.start - self.length + contact, self.end - contact)
    }

    /// The best place for the start of the device that is not occupied.
    fn free_start(&self, others: &[EdgeRange], snap: f64) -> Option<f64> {
        let side_length = self.end - self.start;
        let others: Vec<_> = others
            .iter()
            .map(|range| {
                (
                    self.start + range.start() * side_length,
                    self.start + range.end() * side_length,
                )
            })
            .collect();
        let (min, max) = self.limits();
        let tolerance = PRECISION * side_length;
        let is_free = |start: f64| {
            (min - tolerance..=max + tolerance).contains(&start)
                && others.iter().all(|&(other_start, other_end)| {
                    start + self.length <= other_start + tolerance || other_end <= start + tolerance
                })
        };
        let closest = |starts: &[f64]| {
            starts
                .iter()
                .copied()
                .filter(|&start| is_free(start))
                .min_by(|a, b| {
                    let distance = |start: &f64| (start - self.dragged).abs();
                    distance(a).total_cmp(&distance(b))
                })
        };

        let next_to_others: Vec<_> = others
            .iter()
            .flat_map(|(start, end)| [start - self.length, *end])
            .collect();
        let mut aligned = vec![
            self.start,
            self.end - self.length,
            (self.start + self.end - self.length) / 2.,
        ];
        aligned.extend(&next_to_others);
        closest(&aligned)
            .filter(|start| (start - self.dragged).abs() <= snap)
            .or_else(|| is_free(self.dragged).then_some(self.dragged))
            .or_else(|| closest(&next_to_others))
    }

    fn placement(&self, start: f64, others: &[EdgeRange]) -> Option<Placement> {
        let fraction = |along: f64| round_fraction((along - self.start) / (self.end - self.start));
        // rounding must not make adjacent ranges overlap
        let or_adjacent = |fraction: f64, ends: Vec<f64>| {
            ends.into_iter()
                .find(|end| (end - fraction).abs() < 3. * PRECISION)
                .unwrap_or(fraction)
        };
        let range = EdgeRange::new(
            or_adjacent(fraction(start), others.iter().map(|o| o.end()).collect()),
            or_adjacent(
                fraction(start + self.length),
                others.iter().map(|o| o.start()).collect(),
            ),
        );
        Some(Placement {
            pos: self.pos,
            range: range.ok()?,
        })
    }
}

/// Converts coordinates to those of the area where everything is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f64,
    offset: (f64, f64),
}

impl View {
    /// Shows the displays of this computer and all blocks, with some space to
    /// drag them to any side.
    pub fn fit(
        local: &[DisplayGeometry],
        blocks: &[Block],
        (width, height): (f64, f64),
        margin: f64,
    ) -> Self {
        let local = bounds(local);
        let extent = |size: fn(&Rect) -> f64| {
            let sizes = blocks.iter().map(|b| size(&b.bounds));
            sizes.fold(0., f64::max)
        };
        let content = blocks.iter().map(|b| b.bounds).fold(
            local.expanded(extent(|b| b.width) / 2., extent(|b| b.height) / 2.),
            Rect::union,
        );
        let scale = f64::min(
            (width - 2. * margin).max(1.) / content.width.max(1.),
            (height - 2. * margin).max(1.) / content.height.max(1.),
        );
        let center = content.center();
        Self {
            scale,
            offset: (
                width / 2. - center.0 * scale,
                height / 2. - center.1 * scale,
            ),
        }
    }

    pub fn to_view(self, rect: Rect) -> Rect {
        Rect {
            x: rect.x * self.scale + self.offset.0,
            y: rect.y * self.scale + self.offset.1,
            width: rect.width * self.scale,
            height: rect.height * self.scale,
        }
    }

    /// inverse of [`View::to_view`] for a point
    pub fn to_layout(self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            (x - self.offset.0) / self.scale,
            (y - self.offset.1) / self.scale,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn display(x: i32, y: i32, width: u32, height: u32) -> DisplayGeometry {
        DisplayGeometry {
            x,
            y,
            width,
            height,
        }
    }

    const LOCAL: &[DisplayGeometry] = &[display(0, 0, 2000, 1000)];
    const SMALL: &[DisplayGeometry] = &[display(0, 0, 400, 400)];
    const LARGE: &[DisplayGeometry] = &[display(0, 0, 3000, 2000)];

    fn placement(pos: Position, start: f64, end: f64) -> Placement {
        let range = EdgeRange::new(start, end).unwrap();
        Placement { pos, range }
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[track_caller]
    fn assert_close(a: Rect, b: Rect) {
        for (a, b) in [
            (a.x, b.x),
            (a.y, b.y),
            (a.width, b.width),
            (a.height, b.height),
        ] {
            assert!((a - b).abs() < 0.01, "{a} {b}");
        }
    }

    /// a laptop below another computer, with a third one at the right of that one
    #[test]
    fn separated_devices_are_not_shown_on_top_of_others() {
        let above = [0., -1.289166, 1.481481, 1.289166].try_into().unwrap();
        let above = block_at(LOCAL, LARGE, above).unwrap().bounds;
        let right = [1.481481, -1.447, 1.481481, 1.547].try_into().unwrap();
        let right = block_at(LOCAL, LARGE, right).unwrap().bounds;
        assert!(above.right() <= right.x);
        // the cursor crosses next to this computer, but the other one is there
        let crossing = bounds_at(LARGE, placement(Position::Right, -1.447, 0.1));
        assert!(crossing.x < above.right());
        assert_eq!(
            block_at(&[], LARGE, [0., 0., 1., 1.].try_into().unwrap()),
            None
        );
    }

    #[test]
    fn touching_devices_are_shown_at_the_same_place() {
        let expected = block(LOCAL, SMALL, placement(Position::Left, 0., 0.4)).unwrap();
        let block = block_at(LOCAL, SMALL, [-0.2, 0., 0.2, 0.4].try_into().unwrap()).unwrap();
        assert_close(block.bounds, expected.bounds);
        assert_close(block.displays[0], expected.displays[0]);
    }

    fn bounds_at(device: &[DisplayGeometry], placement: Placement) -> Rect {
        block(LOCAL, device, placement).unwrap().bounds
    }

    fn drop(others: &[Placement], device: &[DisplayGeometry], x: f64, y: f64) -> Option<Placement> {
        drop_target(LOCAL, others, device, (x, y), 30.)
    }

    #[test]
    fn blocks_are_next_to_their_side() {
        use Position::*;
        for (pos, start, end, expected) in [
            (Left, 0.1, 0.5, rect(-400., 100., 400., 400.)),
            (Right, 0.1, 0.5, rect(2000., 100., 400., 400.)),
            (Top, 0.1, 0.3, rect(200., -400., 400., 400.)),
            (Bottom, 0.1, 0.3, rect(200., 1000., 400., 400.)),
        ] {
            assert_close(bounds_at(SMALL, placement(pos, start, end)), expected);
        }
    }

    #[test]
    fn blocks_cover_exactly_their_range() {
        // smaller and larger than the device
        let block = bounds_at(SMALL, placement(Position::Left, 0., 0.2));
        assert_close(block, rect(-200., 0., 200., 200.));
        // only stretched along the side
        let block = bounds_at(SMALL, placement(Position::Left, 0., 1.));
        assert_close(block, rect(-400., 0., 400., 1000.));
    }

    #[test]
    fn displays_without_a_known_size_have_a_placeholder() {
        for displays in [&[][..], &[display(0, 0, 0, 100)]] {
            assert_eq!(natural_size(displays), (1920., 1080.));
            assert!(block(LOCAL, displays, placement(Position::Left, 0., 1.)).is_some());
        }
        // but there is nothing to arrange without the own ones
        assert_eq!(block(&[], SMALL, placement(Position::Left, 0., 1.)), None);
        assert_eq!(drop_target(&[], &[], SMALL, (0., 0.), 30.), None);
    }

    #[test]
    fn dropped_devices_stay_where_they_are() {
        let displays = [display(0, 100, 500, 300), display(500, 0, 400, 600)];
        for device in [SMALL, LARGE, &displays] {
            let (width, height) = natural_size(device);
            for origin in [
                (-width, 117.),
                (2000., -83.),
                (333., -height),
                (-133., 1000.),
            ] {
                let target = drop_target(LOCAL, &[], device, origin, 0.).unwrap();
                assert_close(
                    bounds_at(device, target),
                    rect(origin.0, origin.1, width, height),
                );
            }
        }
    }

    #[test]
    fn the_closest_side_is_used() {
        let pos = |x, y| drop(&[], SMALL, x, y).unwrap().pos;
        assert_eq!(pos(-900., 300.), Position::Left);
        assert_eq!(pos(50., 300.), Position::Left);
        assert_eq!(pos(1500., 300.), Position::Right);
        assert_eq!(pos(800., -50.), Position::Top);
        assert_eq!(pos(800., 2000.), Position::Bottom);
    }

    #[test]
    fn ends_and_centers_are_aligned() {
        let left = |y| drop(&[], SMALL, -400., y).unwrap();
        assert_eq!(left(20.), placement(Position::Left, 0., 0.4));
        assert_eq!(left(-20.), placement(Position::Left, 0., 0.4));
        assert_eq!(left(580.), placement(Position::Left, 0.6, 1.));
        assert_eq!(left(310.), placement(Position::Left, 0.3, 0.7));
        assert_eq!(left(100.), placement(Position::Left, 0.1, 0.5));
        // same size as the side
        let target = drop(&[], LOCAL, 2000., 10.).unwrap();
        assert!(target.range.is_full());
    }

    #[test]
    fn devices_stay_in_contact() {
        let target = drop(&[], SMALL, -400., -380.).unwrap();
        assert_eq!(target, placement(Position::Left, -0.36, 0.04));
        // limited by the side instead of the device
        let target = drop(&[], LARGE, -3000., -1950.);
        assert_eq!(target, Some(placement(Position::Left, -1.9, 0.1)));
    }

    #[test]
    fn occupied_places_are_avoided() {
        let other = placement(Position::Left, 0.3, 0.7);
        let left = |y| drop(&[other], SMALL, -400., y).unwrap();
        // overlaps the lower or upper part
        assert_eq!(left(550.), placement(Position::Left, 0.7, 1.1));
        assert_eq!(left(250.), placement(Position::Left, -0.1, 0.3));
        // aligned with the other device
        assert_eq!(left(720.), placement(Position::Left, 0.7, 1.1));
        // other sides are not affected
        let right = drop(&[other], SMALL, 2000., 300.);
        assert_eq!(right, Some(placement(Position::Right, 0.3, 0.7)));
    }

    #[test]
    fn a_full_side_is_not_used() {
        let full = placement(Position::Left, 0., 1.);
        assert_eq!(drop(&[full], SMALL, -400., 300.), None);
        // there is a gap, but it is too small
        let others = [
            placement(Position::Left, -0.1, 0.4),
            placement(Position::Left, 0.6, 1.2),
        ];
        assert_eq!(drop(&others, SMALL, -400., 300.), None);
    }

    #[test]
    fn adjacent_devices_never_overlap() {
        for height in [997, 1000, 1080, 1117, 1440] {
            let local = [display(0, 0, 1920, height)];
            for third in [1. / 3., 0.1 + 0.2, 0.123_456_789] {
                let other = placement(Position::Left, third, 2. * third);
                for y in [0., f64::from(height)] {
                    let origin = (-400., y);
                    let target = drop_target(&local, &[other], SMALL, origin, 50.).unwrap();
                    assert!(!target.range.overlaps(&other.range), "{target:?} {other:?}");
                }
            }
        }
    }

    #[test]
    fn only_the_outermost_displays_are_a_side() {
        // the right one is lower
        let local = [display(0, 0, 1000, 1000), display(1000, 500, 1000, 1000)];
        let target = drop_target(&local, &[], SMALL, (2000., 500.), 0.).unwrap();
        assert_eq!(target, placement(Position::Right, 0., 0.4));
        let block = block(&local, SMALL, target).unwrap();
        assert_close(block.bounds, rect(2000., 500., 400., 400.));
    }

    #[test]
    fn everything_is_visible() {
        let blocks = [
            block(LOCAL, LARGE, placement(Position::Left, -0.5, 1.5)).unwrap(),
            block(LOCAL, SMALL, placement(Position::Bottom, 0., 0.2)).unwrap(),
        ];
        let area = (440., 220.);
        let view = View::fit(LOCAL, &blocks, area, 10.);
        let local = Rect::from(&LOCAL[0]);
        for rect in [local, blocks[0].bounds, blocks[1].bounds] {
            let shown = view.to_view(rect);
            assert!(shown.x >= 9.99 && shown.y >= 9.99, "{shown:?}");
            assert!(shown.right() <= area.0 - 9.99 && shown.bottom() <= area.1 - 9.99);
            let origin = view.to_layout((shown.x, shown.y));
            assert!((origin.0 - rect.x).abs() < 1e-6 && (origin.1 - rect.y).abs() < 1e-6);
        }
    }
}
