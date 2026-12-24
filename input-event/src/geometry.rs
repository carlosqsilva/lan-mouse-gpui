//! Display geometry and positions along the edges of the display area.

use std::fmt;

use serde::{Deserialize, Serialize};

/// side of the display area
#[derive(Debug, Clone, Copy, Eq, Hash, PartialEq)]
pub enum Position {
    Left,
    Right,
    Top,
    Bottom,
}

impl Position {
    pub fn opposite(&self) -> Self {
        match self {
            Position::Left => Self::Right,
            Position::Right => Self::Left,
            Position::Top => Self::Bottom,
            Position::Bottom => Self::Top,
        }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pos = match self {
            Position::Left => "left",
            Position::Right => "right",
            Position::Top => "top",
            Position::Bottom => "bottom",
        };
        write!(f, "{pos}")
    }
}

/// area covered by a display, in logical pixels
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A point on one side of the display area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePoint {
    pub pos: Position,
    /// 0 is the top / left end of the side, 1 the bottom / right end.
    /// Independent of the resolution, so it can be sent to other devices.
    pub fraction: f64,
}

/// Part of a side, from 0 (top / left end) to 1 (bottom / right end).
///
/// Can extend past either end, for a device that is larger than the side, but
/// always includes a part of it. Never empty, `start` is less than `end`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "(f64, f64)", into = "(f64, f64)")]
pub struct EdgeRange {
    start: f64,
    end: f64,
}

// both ends are finite
impl Eq for EdgeRange {}

#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("invalid range {0} to {1}, expected start < end, with a part between 0 and 1")]
pub struct InvalidEdgeRange(f64, f64);

impl EdgeRange {
    /// the entire side
    pub const FULL: Self = Self { start: 0., end: 1. };

    pub fn new(start: f64, end: f64) -> Result<Self, InvalidEdgeRange> {
        // also rejects NaN
        if start.is_finite() && end.is_finite() && start < end && start < 1. && end > 0. {
            Ok(Self { start, end })
        } else {
            Err(InvalidEdgeRange(start, end))
        }
    }

    pub fn start(&self) -> f64 {
        self.start
    }

    pub fn end(&self) -> f64 {
        self.end
    }

    pub fn is_full(&self) -> bool {
        *self == Self::FULL
    }

    /// Whether a point of the side is in this range. `end` belongs to the next
    /// range, so that adjacent ranges have no point in common.
    pub fn contains(&self, fraction: f64) -> bool {
        self.start <= fraction && (fraction < self.end || self.end == 1. && fraction == 1.)
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// convert a point of the side to a point relative to this range
    pub fn to_relative(&self, fraction: f64) -> f64 {
        ((fraction - self.start) / (self.end - self.start)).clamp(0., 1.)
    }

    /// Where this device is, as seen from a device that occupies this range.
    ///
    /// That is on the opposite side. The size of the displays doesn't matter:
    /// if the other device covers half of this side, this one is twice as long.
    pub fn mirrored(&self) -> Self {
        let length = self.end - self.start;
        let (start, end) = (-self.start / length, (1. - self.start) / length);
        // rounding could leave no part of the side
        Self::new(round_fraction(start), round_fraction(end)).unwrap_or(Self { start, end })
    }

    /// Convert a point relative to this range to a point of the side.
    /// Points past its ends are moved to the closest end.
    pub fn to_side(&self, relative: f64) -> f64 {
        (self.start + relative * (self.end - self.start))
            .clamp(self.start.max(0.), self.end.min(1.))
    }
}

/// Precision of ranges that are calculated. Coarse enough to hide rounding
/// errors in the configuration, but far below a pixel.
pub const PRECISION: f64 = 1. / STEPS;
const STEPS: f64 = 1e6;

/// Rounds to [`PRECISION`], e.g. 0.30000000000000004 to 0.3.
pub fn round_fraction(fraction: f64) -> f64 {
    // adding 0 turns -0 into 0
    (fraction * STEPS).round() / STEPS + 0.
}

impl Default for EdgeRange {
    fn default() -> Self {
        Self::FULL
    }
}

impl fmt::Display for EdgeRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} to {}", self.start, self.end)
    }
}

impl TryFrom<(f64, f64)> for EdgeRange {
    type Error = InvalidEdgeRange;

    fn try_from((start, end): (f64, f64)) -> Result<Self, Self::Error> {
        Self::new(start, end)
    }
}

impl From<EdgeRange> for (f64, f64) {
    fn from(range: EdgeRange) -> Self {
        (range.start, range.end)
    }
}

/// Area covered by a device, in relation to another one: that one is the square
/// from (0, 0) to (1, 1). Never empty.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "[f64; 4]", into = "[f64; 4]")]
pub struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

// all values are finite
impl Eq for Bounds {}

#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("invalid bounds {0:?}, expected x, y, width > 0, height > 0")]
pub struct InvalidBounds([f64; 4]);

impl TryFrom<[f64; 4]> for Bounds {
    type Error = InvalidBounds;

    fn try_from(values: [f64; 4]) -> Result<Self, Self::Error> {
        let [x, y, width, height] = values;
        // also rejects NaN
        if values.iter().all(|v| v.is_finite()) && width > 0. && height > 0. {
            Ok(Self {
                x,
                y,
                width,
                height,
            })
        } else {
            Err(InvalidBounds(values))
        }
    }
}

impl From<Bounds> for [f64; 4] {
    fn from(bounds: Bounds) -> Self {
        [bounds.x, bounds.y, bounds.width, bounds.height]
    }
}

/// Distance to the outermost pixel when placing the cursor. On that pixel,
/// KWin's barrier would be triggered by the next movement in any direction.
const INSET: f64 = 1.;

/// extent of a display, seen from one side
#[derive(Clone, Copy)]
struct Extent {
    /// coordinates along the side, `end` is exclusive
    start: f64,
    end: f64,
    /// coordinates perpendicular to the side, `far` is exclusive
    near: f64,
    far: f64,
}

impl Extent {
    fn new(display: &Display, pos: Position) -> Self {
        let (x, y) = (display.x as f64, display.y as f64);
        let (w, h) = (display.width as f64, display.height as f64);
        let (start, end, near, far) = match pos {
            Position::Left | Position::Right => (y, y + h, x, x + w),
            Position::Top | Position::Bottom => (x, x + w, y, y + h),
        };
        Self {
            start,
            end,
            near,
            far,
        }
    }

    /// how far this display reaches towards the given side
    fn reach(&self, pos: Position) -> f64 {
        match pos {
            Position::Left | Position::Top => -self.near,
            Position::Right | Position::Bottom => self.far,
        }
    }

    fn distance_along(&self, along: f64) -> f64 {
        (self.start - along).max(along - self.end).max(0.)
    }
}

/// The displays that make up a side, i.e. those touching the outermost
/// coordinate. Never contains empty displays.
fn side(displays: &[Display], pos: Position) -> Vec<Extent> {
    let mut extents: Vec<_> = displays
        .iter()
        .filter(|d| d.width > 0 && d.height > 0)
        .map(|d| Extent::new(d, pos))
        .collect();
    let outermost = extents
        .iter()
        .map(|e| e.reach(pos))
        .fold(f64::NEG_INFINITY, f64::max);
    extents.retain(|e| e.reach(pos) == outermost);
    extents
}

/// start and end of a side, `None` if it has no displays
fn range(side: &[Extent]) -> Option<(f64, f64)> {
    side.iter()
        .map(|e| (e.start, e.end))
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Coordinates where a side starts and ends, i.e. what 0 and 1 of
/// [`EdgePoint::fraction`] refer to. `None` if there are no displays.
pub fn side_span(displays: &[Display], pos: Position) -> Option<(f64, f64)> {
    range(&side(displays, pos))
}

/// Where along the given side a point is, see [`EdgePoint::fraction`].
/// Points beyond the ends of the side are moved to the closest end.
///
/// `None` if there are no displays or the point is not finite.
pub fn edge_fraction(displays: &[Display], pos: Position, point: (f64, f64)) -> Option<f64> {
    let (start, end) = range(&side(displays, pos))?;
    let along = match pos {
        Position::Left | Position::Right => point.1,
        Position::Top | Position::Bottom => point.0,
    };
    along
        .is_finite()
        .then(|| ((along - start) / (end - start)).clamp(0., 1.))
}

/// Coordinates to place the cursor at, slightly inside of the display area.
/// Points in a gap between displays are moved to the closest display.
///
/// `None` if there are no displays or the fraction is not finite.
pub fn edge_point(displays: &[Display], point: EdgePoint) -> Option<(f64, f64)> {
    let EdgePoint { pos, fraction } = point;
    if !fraction.is_finite() {
        return None;
    }
    let side = side(displays, pos);
    let (start, end) = range(&side)?;
    let along = start + fraction.clamp(0., 1.) * (end - start);
    let display = side
        .iter()
        .min_by(|a, b| a.distance_along(along).total_cmp(&b.distance_along(along)))?;
    let along = along.clamp(display.start, display.end - 1.);
    let (near, last) = (display.near, display.far - 1.);
    let across = match pos {
        Position::Left | Position::Top => (near + INSET).min(last),
        Position::Right | Position::Bottom => (last - INSET).max(near),
    };
    Some(match pos {
        Position::Left | Position::Right => (across, along),
        Position::Top | Position::Bottom => (along, across),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Position::*;

    const fn display(x: i32, y: i32, width: u32, height: u32) -> Display {
        Display {
            x,
            y,
            width,
            height,
        }
    }

    const FULL_HD: Display = display(0, 0, 1920, 1080);

    fn point(displays: &[Display], pos: Position, fraction: f64) -> Option<(f64, f64)> {
        edge_point(displays, EdgePoint { pos, fraction })
    }

    #[test]
    fn points_are_just_inside_of_each_side() {
        let d = [FULL_HD];
        assert_eq!(point(&d, Left, 0.5), Some((1., 540.)));
        assert_eq!(point(&d, Right, 0.5), Some((1918., 540.)));
        assert_eq!(point(&d, Top, 0.5), Some((960., 1.)));
        assert_eq!(point(&d, Bottom, 0.5), Some((960., 1078.)));
        // the ends are still on the display
        assert_eq!(point(&d, Left, 0.), Some((1., 0.)));
        assert_eq!(point(&d, Left, 1.), Some((1., 1079.)));
    }

    #[test]
    fn fraction_is_independent_of_the_resolution() {
        let fraction = edge_fraction(&[FULL_HD], Right, (1919., 270.)).unwrap();
        assert_eq!(fraction, 0.25);
        let other = [display(0, 0, 2560, 1440)];
        assert_eq!(point(&other, Left, fraction), Some((1., 360.)));
    }

    #[test]
    fn points_outside_are_clamped() {
        assert_eq!(edge_fraction(&[FULL_HD], Left, (-50., -20.)), Some(0.));
        assert_eq!(edge_fraction(&[FULL_HD], Left, (-50., 2000.)), Some(1.));
        assert_eq!(point(&[FULL_HD], Left, 7.), Some((1., 1079.)));
    }

    #[test]
    fn only_the_outermost_displays_form_a_side() {
        // small display to the left of a large one, with negative coordinates
        let d = [display(-1280, 200, 1280, 720), display(0, 0, 2560, 1440)];
        assert_eq!(point(&d, Left, 0.), Some((-1279., 200.)));
        assert_eq!(edge_fraction(&d, Left, (-1280., 560.)), Some(0.5));
        assert_eq!(point(&d, Right, 0.5), Some((2558., 720.)));
        assert_eq!(point(&d, Top, 0.), Some((0., 1.)));
    }

    #[test]
    fn a_side_can_span_displays() {
        let d = [FULL_HD, display(1920, 0, 1920, 1080)];
        assert_eq!(point(&d, Bottom, 0.75), Some((2880., 1078.)));
        assert_eq!(edge_fraction(&d, Bottom, (2880., 1079.)), Some(0.75));
    }

    #[test]
    fn gaps_are_skipped() {
        // the left side has a gap from 100 to 300, filled by an inner display
        let d = [
            display(0, 0, 100, 100),
            display(50, 100, 100, 200),
            display(0, 300, 100, 100),
        ];
        assert_eq!(point(&d, Left, 0.3), Some((1., 99.)));
        assert_eq!(point(&d, Left, 0.7), Some((1., 300.)));
    }

    #[test]
    fn unusable_input_is_rejected() {
        let empty = display(0, 0, 0, 0);
        for d in [&[][..], &[empty][..]] {
            assert_eq!(point(d, Left, 0.5), None);
            assert_eq!(edge_fraction(d, Left, (0., 0.)), None);
        }
        assert_eq!(point(&[FULL_HD], Left, f64::NAN), None);
        assert_eq!(edge_fraction(&[FULL_HD], Left, (0., f64::NAN)), None);
        // removed displays are reported as empty for a moment
        assert_eq!(point(&[empty, FULL_HD], Left, 0.), Some((1., 0.)));
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        for (start, end) in [
            (0.5, 0.5),
            (0.6, 0.5),
            // no part of the side
            (-0.5, 0.),
            (1., 1.5),
            (f64::NAN, 1.),
            (0., f64::NAN),
            (f64::NEG_INFINITY, 1.),
            (0., f64::INFINITY),
        ] {
            assert!(EdgeRange::new(start, end).is_err(), "{start} {end}");
        }
        assert_eq!(EdgeRange::new(0., 1.), Ok(EdgeRange::FULL));
    }

    #[test]
    fn a_range_can_extend_past_the_side() {
        // e.g. a device twice as high as this side, centered
        let range = EdgeRange::new(-0.5, 1.5).unwrap();
        assert!(range.contains(0.) && range.contains(1.));
        assert_eq!(range.to_relative(0.), 0.25);
        assert_eq!(range.to_relative(1.), 0.75);
        assert_eq!(range.to_side(0.5), 0.5);
        // the parts of the device that are not next to the side
        assert_eq!(range.to_side(0.1), 0.);
        assert_eq!(range.to_side(1.), 1.);

        let above = EdgeRange::new(-1., 0.5).unwrap();
        let below = EdgeRange::new(0.5, 2.).unwrap();
        assert!(!above.overlaps(&below) && above.overlaps(&range));
    }

    #[test]
    fn mirrored_ranges() {
        let range = |start, end| EdgeRange::new(start, end).unwrap();
        assert_eq!(EdgeRange::FULL.mirrored(), EdgeRange::FULL);
        assert_eq!(range(0., 0.5).mirrored(), range(0., 2.));
        assert_eq!(range(0.5, 1.).mirrored(), range(-1., 1.));
        assert_eq!(range(-0.5, 1.5).mirrored(), range(0.25, 0.75));

        for range in [
            range(0.1, 0.8),
            range(-0.327023, 0.413718),
            range(0.9, 2.5),
            range(0., 0.675),
        ] {
            let mirrored = range.mirrored();
            // both devices agree on where the cursor crosses
            for fraction in [0.05, 0.3, 0.95] {
                if range.contains(fraction) {
                    let other = range.to_relative(fraction);
                    assert!((mirrored.to_relative(other) - fraction).abs() < 1e-5);
                }
            }
            let twice = mirrored.mirrored();
            assert!((twice.start - range.start).abs() < 1e-5);
            assert!((twice.end - range.end).abs() < 1e-5);
        }
        // not next to the side any more after rounding
        assert!(range(-1., 1e-9).mirrored().start < 1.);
    }

    #[test]
    fn side_spans() {
        let displays = [display(0, 0, 1000, 800), display(1000, -200, 500, 600)];
        assert_eq!(side_span(&displays, Position::Left), Some((0., 800.)));
        assert_eq!(side_span(&displays, Position::Right), Some((-200., 400.)));
        assert_eq!(side_span(&[], Position::Left), None);
    }

    #[test]
    fn adjacent_ranges_share_no_point() {
        let first = EdgeRange::new(0., 0.5).unwrap();
        let second = EdgeRange::new(0.5, 1.).unwrap();
        assert!(!first.overlaps(&second) && !second.overlaps(&first));
        assert!(first.contains(0.) && first.contains(0.4999) && !first.contains(0.5));
        assert!(second.contains(0.5) && second.contains(1.));
        assert!(first.overlaps(&first) && first.overlaps(&EdgeRange::FULL));
    }

    #[test]
    fn a_range_maps_to_the_whole_other_side() {
        let range = EdgeRange::new(0.25, 0.75).unwrap();
        assert_eq!(range.to_relative(0.25), 0.);
        assert_eq!(range.to_relative(0.5), 0.5);
        assert_eq!(range.to_relative(1.), 1.);
        assert_eq!(range.to_side(0.), 0.25);
        assert_eq!(range.to_side(1.), 0.75);
        for i in 0..=10 {
            let fraction = i as f64 / 10.;
            let back = range.to_relative(range.to_side(fraction));
            assert!((back - fraction).abs() < 1e-9);
        }
    }

    #[test]
    fn crossing_back_returns_to_the_same_place() {
        let d = [display(-1280, 200, 1280, 720), display(0, 0, 2560, 1440)];
        for pos in [Left, Right, Top, Bottom] {
            for i in 0..=20 {
                let fraction = i as f64 / 20.;
                let there = point(&d, pos, fraction).unwrap();
                let fraction = edge_fraction(&d, pos, there).unwrap();
                let back = point(&d, pos, fraction).unwrap();
                let distance = (there.0 - back.0).hypot(there.1 - back.1);
                assert!(distance < 1e-6, "{pos} {there:?} {back:?}");
            }
        }
    }
}
