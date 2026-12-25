// SPDX-License-Identifier: GPL-3.0-or-later
//! OSM input for the packer: PBF reading, tag rules and graph extraction.

pub mod graph;
pub mod places;
pub mod read;
pub mod tags;

/// An OSM tag list. Readers keep only the keys the packer uses.
pub type Tags = Vec<(String, String)>;

/// A bounding box in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min_lon: f64,
    pub min_lat: f64,
    pub max_lon: f64,
    pub max_lat: f64,
}

impl Bounds {
    /// Parses `minlon,minlat,maxlon,maxlat`. Errors never echo the value.
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || "invalid --bounds: expected minlon,minlat,maxlon,maxlat".to_string();
        let v: Vec<f64> = s
            .split(',')
            .map(|p| p.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|_| bad())?;
        let [x0, y0, x1, y1] = v[..] else {
            return Err(bad());
        };
        let ok = v.iter().all(|n| n.is_finite())
            && (-180.0..=180.0).contains(&x0)
            && (-180.0..=180.0).contains(&x1)
            && (-90.0..=90.0).contains(&y0)
            && (-90.0..=90.0).contains(&y1)
            && x0 < x1
            && y0 < y1;
        if ok {
            Ok(Bounds {
                min_lon: x0,
                min_lat: y0,
                max_lon: x1,
                max_lat: y1,
            })
        } else {
            Err(bad())
        }
    }

    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        (self.min_lon..=self.max_lon).contains(&lon) && (self.min_lat..=self.max_lat).contains(&lat)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmNode {
    pub id: i64,
    pub lon: f64,
    pub lat: f64,
    /// Only the keys of [`tags::is_node_key`] are kept for nodes.
    pub tags: Tags,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OsmWay {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestrictionKind {
    /// `no_*`: forbids the turn.
    No,
    /// `only_*`: forbids every other turn.
    Only,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsmRestriction {
    pub kind: RestrictionKind,
    pub from_way: i64,
    /// `None` for a restriction that goes via a way (not supported).
    pub via_node: Option<i64>,
    pub to_way: i64,
}

/// Routable ways, their nodes and the restrictions between them.
#[derive(Clone, Debug, Default)]
pub struct OsmData {
    pub nodes: Vec<OsmNode>,
    pub ways: Vec<OsmWay>,
    pub restrictions: Vec<OsmRestriction>,
}
