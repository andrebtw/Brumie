// SPDX-License-Identifier: GPL-3.0-or-later
//! A route's shape prepared for matching: cumulative metres and segment
//! bearings, measured in a local equirectangular frame per segment.
use alloc::vec::Vec;

use crate::geo::LonLat;

/// Metres per degree of latitude (mean Earth radius).
const M_PER_DEG: f64 = 6_371_008.8 * core::f64::consts::PI / 180.0;

/// A segment pointing more than this away from the heading is driven the
/// wrong way.
pub(crate) const WRONG_WAY_DEG: f32 = 90.0;
/// Added to the distance of a segment driven the wrong way.
const WRONG_WAY_PENALTY_M: f64 = 30.0;
/// A later segment must score better by more than this to win (rounding
/// makes equal distances differ slightly).
const TIE_M: f64 = 0.01;

/// A position projected on a [`RouteLine`].
#[derive(Clone, Copy)]
pub(crate) struct Projection {
    /// Metres from the line's start.
    pub along_m: f64,
    /// Metres from the position to `point`.
    pub distance_m: f64,
    /// Bearing of the matched segment, degrees clockwise from north.
    pub bearing_deg: f32,
    /// Index of the matched segment's first point in the shape.
    pub segment: u32,
    /// The point on the line.
    pub point: LonLat,
}

/// A route shape with cumulative metres and segment bearings. Built once
/// per route; projecting allocates nothing.
pub(crate) struct RouteLine {
    pts: Vec<LonLat>,
    /// Metres from the start to each point (`pts.len()` values).
    cum: Vec<f64>,
    /// Bearing of each segment (`pts.len() - 1` values); a zero-length
    /// segment takes the bearing before it.
    bearing: Vec<f32>,
}

/// The vector from `a` to `b` in metres (east, north), longitude scaled by
/// `k` (see [`scale`]).
pub(crate) fn local(a: LonLat, b: LonLat, k: f64) -> (f64, f64) {
    ((b.lon - a.lon) * k * M_PER_DEG, (b.lat - a.lat) * M_PER_DEG)
}

/// The point `(dx, dy)` metres (east, north) from `a`; `k` as from [`scale`].
pub(crate) fn shifted(a: LonLat, dx: f64, dy: f64, k: f64) -> LonLat {
    LonLat {
        lon: a.lon + dx / (k * M_PER_DEG),
        lat: a.lat + dy / M_PER_DEG,
    }
}

/// Longitude scale (cos of the latitude) for a segment.
pub(crate) fn scale(a: LonLat, b: LonLat) -> f64 {
    libm::cos(((a.lat + b.lat) / 2.0).to_radians())
}

/// Angle between two bearings, `0..=180` degrees.
pub(crate) fn angle_between(a: f32, b: f32) -> f32 {
    let d = libm::fmodf(libm::fabsf(a - b), 360.0);
    if d > 180.0 { 360.0 - d } else { d }
}

impl RouteLine {
    pub(crate) fn new(shape: &[LonLat]) -> Self {
        let mut cum = Vec::with_capacity(shape.len());
        let mut bearing = Vec::with_capacity(shape.len().saturating_sub(1));
        let mut total = 0.0;
        let mut last_bearing = 0.0;
        if !shape.is_empty() {
            cum.push(0.0);
        }
        for w in shape.windows(2) {
            let (dx, dy) = local(w[0], w[1], scale(w[0], w[1]));
            let len = libm::hypot(dx, dy);
            total += len;
            cum.push(total);
            if len > 0.0 {
                let b = libm::atan2(dx, dy).to_degrees() as f32;
                last_bearing = if b < 0.0 { b + 360.0 } else { b };
            }
            bearing.push(last_bearing);
        }
        Self {
            pts: Vec::from(shape),
            cum,
            bearing,
        }
    }

    /// Total length in metres.
    pub(crate) fn length_m(&self) -> f64 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    /// Bearing of the first segment that has a length; `None` when none
    /// has.
    pub(crate) fn start_bearing(&self) -> Option<f32> {
        self.cum
            .windows(2)
            .position(|w| w[1] > w[0])
            .and_then(|i| self.bearing.get(i).copied())
    }

    /// Metres from the start to shape point `i` (the end for an index past
    /// it).
    pub(crate) fn along_of_index(&self, i: u32) -> f64 {
        let i = usize::try_from(i).unwrap_or(usize::MAX);
        self.cum.get(i).copied().unwrap_or_else(|| self.length_m())
    }

    /// The point `along_m` metres from the start (clamped to the line), the
    /// bearing there and the index of its segment's first point. An empty
    /// line gives the origin.
    pub(crate) fn point_at(&self, along_m: f64) -> (LonLat, f32, u32) {
        let n = self.pts.len();
        if n == 0 {
            return (LonLat { lon: 0.0, lat: 0.0 }, 0.0, 0);
        }
        if n == 1 {
            return (self.pts[0], 0.0, 0);
        }
        let a = if along_m.is_nan() {
            0.0
        } else {
            along_m.max(0.0).min(self.length_m())
        };
        let i = self
            .cum
            .partition_point(|&c| c <= a)
            .saturating_sub(1)
            .min(n - 2);
        let (c0, c1) = (self.cum[i], self.cum[i + 1]);
        let t = if c1 > c0 { (a - c0) / (c1 - c0) } else { 0.0 };
        let (p, q) = (self.pts[i], self.pts[i + 1]);
        let point = LonLat {
            lon: p.lon + (q.lon - p.lon) * t,
            lat: p.lat + (q.lat - p.lat) * t,
        };
        (point, self.bearing[i], u32::try_from(i).unwrap_or(u32::MAX))
    }

    /// The best match of `p` on the part of the line from `from_m` to
    /// `to_m` metres: least distance, plus [`WRONG_WAY_PENALTY_M`] for a
    /// segment pointing more than 90 degrees from `heading_deg` when it is
    /// known. Ties (within 1 cm) go to the earlier segment. `None` for an
    /// empty line, a window that is empty or not a number, or a position so
    /// far out that no distance is finite.
    pub(crate) fn project(
        &self,
        p: LonLat,
        from_m: f64,
        to_m: f64,
        heading_deg: Option<f32>,
    ) -> Option<Projection> {
        if from_m.is_nan() || to_m.is_nan() || from_m > to_m {
            return None;
        }
        let n = self.pts.len();
        match self.pts.as_slice() {
            [] => return None,
            [q] => {
                let (dx, dy) = local(*q, p, scale(*q, p));
                return Some(Projection {
                    along_m: 0.0,
                    distance_m: libm::hypot(dx, dy),
                    bearing_deg: 0.0,
                    segment: 0,
                    point: *q,
                });
            }
            _ => {}
        }
        // The first segment that ends at or after `from_m`.
        let first = self
            .cum
            .partition_point(|&c| c < from_m)
            .saturating_sub(1)
            .min(n - 2);
        let mut best: Option<(f64, Projection)> = None;
        for i in first..n - 1 {
            let (c0, c1) = (self.cum[i], self.cum[i + 1]);
            if c0 > to_m {
                break;
            }
            if c1 < from_m {
                continue;
            }
            let (a, b) = (self.pts[i], self.pts[i + 1]);
            let k = scale(a, b);
            let (sx, sy) = local(a, b, k);
            let (px, py) = local(a, p, k);
            let len = c1 - c0;
            let len2 = sx * sx + sy * sy;
            // The part of the segment inside the window.
            let (lo, hi) = if len > 0.0 {
                (
                    ((from_m - c0) / len).clamp(0.0, 1.0),
                    ((to_m - c0) / len).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0)
            };
            let t = if len2 > 0.0 {
                ((px * sx + py * sy) / len2).max(lo).min(hi)
            } else {
                lo
            };
            let (qx, qy) = (sx * t, sy * t);
            let distance_m = libm::hypot(px - qx, py - qy);
            let bearing_deg = self.bearing[i];
            let wrong_way =
                heading_deg.is_some_and(|h| angle_between(h, bearing_deg) > WRONG_WAY_DEG);
            let score = distance_m + if wrong_way { WRONG_WAY_PENALTY_M } else { 0.0 };
            if !score.is_finite() {
                continue;
            }
            if best.as_ref().is_some_and(|(s, _)| *s <= score + TIE_M) {
                continue;
            }
            let point = LonLat {
                lon: a.lon + (b.lon - a.lon) * t,
                lat: a.lat + (b.lat - a.lat) * t,
            };
            let along_m = if t >= 1.0 { c1 } else { c0 + len * t };
            best = Some((
                score,
                Projection {
                    along_m,
                    distance_m,
                    bearing_deg,
                    segment: u32::try_from(i).unwrap_or(u32::MAX),
                    point,
                },
            ));
        }
        best.map(|(_, proj)| proj)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::testgraph::offset;

    fn at(east_m: f64, north_m: f64) -> LonLat {
        offset(
            LonLat {
                lon: 2.1,
                lat: 48.1,
            },
            east_m,
            north_m,
        )
    }

    /// East 1000 m, then south 500 m.
    fn l_line() -> RouteLine {
        RouteLine::new(&[at(0.0, 0.0), at(1000.0, 0.0), at(1000.0, -500.0)])
    }

    #[test]
    fn lengths_and_bearings() {
        let l = l_line();
        assert!((l.length_m() - 1500.0).abs() < 0.5, "{}", l.length_m());
        assert!((l.along_of_index(1) - 1000.0).abs() < 0.5);
        assert_eq!(l.along_of_index(99), l.length_m());
        assert!((l.bearing[0] - 90.0).abs() < 0.1, "{}", l.bearing[0]);
        assert!((l.bearing[1] - 180.0).abs() < 0.1, "{}", l.bearing[1]);
    }

    #[test]
    fn projects_inside_the_window() {
        let l = l_line();
        let p = l.project(at(400.0, 10.0), 0.0, 2000.0, None).unwrap();
        assert!((p.along_m - 400.0).abs() < 0.5 && (p.distance_m - 10.0).abs() < 0.5);
        assert_eq!(p.segment, 0);
        // Clamped to the window's end.
        let p = l.project(at(800.0, 0.0), 0.0, 500.0, None).unwrap();
        assert!((p.along_m - 500.0).abs() < 0.5 && (p.distance_m - 300.0).abs() < 0.5);
        // The second segment only.
        let p = l.project(at(400.0, 0.0), 1100.0, 2000.0, None).unwrap();
        assert_eq!(p.segment, 1);
        assert!((p.along_m - 1100.0).abs() < 0.5);
        // Past the end.
        let p = l.project(at(1000.0, -525.0), 0.0, 5000.0, None).unwrap();
        assert!(p.along_m == l.length_m() && (p.distance_m - 25.0).abs() < 0.5);
        assert!(l.project(at(0.0, 0.0), f64::NAN, 10.0, None).is_none());
        // Finite but out of range: distances overflow, no match.
        for far in [
            LonLat {
                lon: 2.1,
                lat: 1e304,
            },
            LonLat {
                lon: 1e304,
                lat: 48.1,
            },
        ] {
            assert!(l.project(far, 0.0, 2000.0, None).is_none());
        }
        assert!(l.project(at(0.0, 0.0), 10.0, 5.0, None).is_none());
        assert!(
            RouteLine::new(&[])
                .project(at(0.0, 0.0), 0.0, 1.0, None)
                .is_none()
        );
    }

    #[test]
    fn point_at_walks_the_line() {
        let l = l_line();
        let (p, b, seg) = l.point_at(400.0);
        assert!((b - 90.0).abs() < 0.1 && seg == 0);
        assert!(l.project(p, 0.0, 2000.0, None).unwrap().distance_m < 0.5);
        let (_, b, seg) = l.point_at(1200.0);
        assert!((b - 180.0).abs() < 0.1 && seg == 1);
        // Clamped at both ends.
        let (p, _, seg) = l.point_at(1e9);
        assert!(seg == 1 && l.project(p, 0.0, 2000.0, None).unwrap().along_m > 1499.0);
        let (_, _, seg) = l.point_at(-5.0);
        assert_eq!(seg, 0);
        assert_eq!(l.point_at(f64::NAN).2, 0);
        // A NaN shape point makes the length NaN: no panic.
        let bad = RouteLine::new(&[at(0.0, 0.0), at(f64::NAN, 0.0), at(500.0, 0.0)]);
        bad.point_at(10.0);
        bad.project(at(1.0, 1.0), 0.0, 100.0, None);
        bad.project(at(1.0, 1.0), f64::NAN, 100.0, None);
    }

    #[test]
    fn heading_breaks_near_ties() {
        // Out east and back west on the same road: the heading picks the pass.
        let line = RouteLine::new(&[at(0.0, 0.0), at(500.0, 0.0), at(0.0, 0.0)]);
        let p = line
            .project(at(200.0, 2.0), 0.0, 1000.0, Some(270.0))
            .unwrap();
        assert!((p.along_m - 800.0).abs() < 0.5, "{}", p.along_m);
        let p = line
            .project(at(200.0, 2.0), 0.0, 1000.0, Some(90.0))
            .unwrap();
        assert!((p.along_m - 200.0).abs() < 0.5, "{}", p.along_m);
        // Without a heading the earlier pass wins a tie.
        let p = line.project(at(200.0, 0.0), 0.0, 1000.0, None).unwrap();
        assert!((p.along_m - 200.0).abs() < 0.5, "{}", p.along_m);
        assert_eq!(angle_between(350.0, 10.0), 20.0);
        assert_eq!(angle_between(-90.0, 90.0), 180.0);
    }
}
