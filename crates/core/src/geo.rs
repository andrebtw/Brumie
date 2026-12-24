// SPDX-License-Identifier: GPL-3.0-or-later
//! Geographic primitives: Web Mercator projection and tile ids.

use core::f64::consts::PI;

/// Maximum latitude representable in Web Mercator, in degrees.
const MAX_LAT: f64 = 85.051_128_78;

/// A geographic position in degrees (WGS84).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LonLat {
    pub lon: f64,
    pub lat: f64,
}

/// A Web Mercator position, both axes in `0.0..=1.0`, y pointing down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldPoint {
    pub x: f64,
    pub y: f64,
}

/// A tile address. Valid for `z <= 31`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

/// Projects a position to Web Mercator world coordinates (latitude clamped).
pub fn project(p: LonLat) -> WorldPoint {
    let lat = p.lat.clamp(-MAX_LAT, MAX_LAT);
    let x = (p.lon + 180.0) / 360.0;
    let s = libm::tan(PI / 4.0 + lat.to_radians() / 2.0);
    let y = (1.0 - libm::log(s) / PI) / 2.0;
    WorldPoint {
        x,
        y: y.clamp(0.0, 1.0),
    }
}

/// Inverse of [`project`].
pub fn unproject(p: WorldPoint) -> LonLat {
    let lon = p.x * 360.0 - 180.0;
    let lat = libm::atan(libm::sinh(PI * (1.0 - 2.0 * p.y))).to_degrees();
    LonLat { lon, lat }
}

/// Edge length of a tile at zoom `z`, in world units.
pub fn tile_size(z: u8) -> f64 {
    1.0 / (1u64 << z.min(31)) as f64
}

/// The tile containing `p` at zoom `z` (`z <= 31`); out-of-range input clamps.
pub fn tile_containing(p: WorldPoint, z: u8) -> TileId {
    let z = z.min(31);
    let n = (1u64 << z) as f64;
    let max = n - 1.0;
    let clamp = |v: f64| {
        let t = libm::floor(v * n);
        if t.is_nan() {
            0
        } else {
            t.clamp(0.0, max) as u32
        }
    };
    TileId {
        z,
        x: clamp(p.x),
        y: clamp(p.y),
    }
}

/// North-west corner of a tile in world coordinates.
pub fn tile_origin(t: TileId) -> WorldPoint {
    let s = tile_size(t.z);
    WorldPoint {
        x: t.x as f64 * s,
        y: t.y as f64 * s,
    }
}

/// PMTiles v3 tile id: tiles of all lower zooms first, then the Hilbert index.
pub fn tile_hilbert_id(t: TileId) -> u64 {
    let z = t.z.min(31);
    let mut acc: u64 = 0;
    for i in 0..z {
        acc += 1u64 << (2 * i as u32);
    }
    let n: u64 = 1u64 << z;
    let (mut x, mut y) = (t.x as u64, t.y as u64);
    let mut d: u64 = 0;
    let mut s = n / 2;
    while s > 0 {
        let rx = u64::from(x & s > 0);
        let ry = u64::from(y & s > 0);
        d += s * s * ((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = n - 1 - x;
                y = n - 1 - y;
            }
            core::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    acc + d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_projects_to_center() {
        let w = project(LonLat { lon: 0.0, lat: 0.0 });
        assert!((w.x - 0.5).abs() < 1e-12 && (w.y - 0.5).abs() < 1e-12);
    }
    #[test]
    fn round_trip_clermont() {
        let p = LonLat {
            lon: 3.0863,
            lat: 45.7772,
        };
        let q = unproject(project(p));
        assert!((p.lon - q.lon).abs() < 1e-9 && (p.lat - q.lat).abs() < 1e-9);
    }
    #[test]
    fn polar_lat_is_clamped() {
        assert!(
            project(LonLat {
                lon: 0.0,
                lat: 89.9
            })
            .y >= 0.0
        );
        assert!(
            project(LonLat {
                lon: 0.0,
                lat: -89.9
            })
            .y <= 1.0
        );
    }
    #[test]
    fn tile_containing_edges() {
        assert_eq!(
            tile_containing(WorldPoint { x: 1.0, y: 1.0 }, 2),
            TileId { z: 2, x: 3, y: 3 }
        );
        assert_eq!(
            tile_containing(WorldPoint { x: -0.1, y: 0.0 }, 2),
            TileId { z: 2, x: 0, y: 0 }
        );
    }
    #[test]
    fn hilbert_ids_match_pmtiles_spec() {
        assert_eq!(tile_hilbert_id(TileId { z: 0, x: 0, y: 0 }), 0);
        assert_eq!(tile_hilbert_id(TileId { z: 1, x: 0, y: 0 }), 1);
        assert_eq!(tile_hilbert_id(TileId { z: 1, x: 0, y: 1 }), 2);
        assert_eq!(tile_hilbert_id(TileId { z: 1, x: 1, y: 1 }), 3);
        assert_eq!(tile_hilbert_id(TileId { z: 1, x: 1, y: 0 }), 4);
        assert_eq!(tile_hilbert_id(TileId { z: 2, x: 0, y: 0 }), 5);
        assert_eq!(
            tile_hilbert_id(TileId {
                z: 12,
                x: 3423,
                y: 1763
            }),
            19_078_479
        ); // PMTiles spec test vector
    }
}
