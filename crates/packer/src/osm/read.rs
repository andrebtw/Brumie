// SPDX-License-Identifier: GPL-3.0-or-later
//! PBF reader. Two passes keep memory down: the first collects routable ways
//! and turn restrictions, the second only the nodes those ways use.

use std::path::Path;

use osmpbf::{Element, ElementReader, RelMemberType};

use super::tags::{self, get};
use super::{Bounds, OsmData, OsmNode, OsmRestriction, OsmWay, RestrictionKind, Tags};

fn keep<'a>(it: impl Iterator<Item = (&'a str, &'a str)>, f: fn(&str) -> bool) -> Tags {
    it.filter(|(k, _)| f(k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn osm_node<'a>(
    id: i64,
    lon: f64,
    lat: f64,
    t: impl Iterator<Item = (&'a str, &'a str)>,
) -> OsmNode {
    OsmNode {
        id,
        lon,
        lat,
        tags: keep(t, |k| k == "highway"),
    }
}

/// Reads routable ways and restrictions, then only the nodes they use.
/// Keeps ways with at least one node inside `bounds`. Errors never include
/// coordinates.
pub fn load(pbf: &Path, bounds: Bounds) -> Result<OsmData, String> {
    let open = || ElementReader::from_path(pbf).map_err(|e| format!("cannot read PBF: {e}"));

    // Pass 1: ways and relations.
    let mut ways: Vec<OsmWay> = Vec::new();
    let mut restrictions: Vec<OsmRestriction> = Vec::new();
    open()?
        .for_each(|el| match el {
            Element::Way(w) => {
                let t = keep(w.tags(), tags::is_way_key);
                if tags::parse_way(&t).is_some() {
                    ways.push(OsmWay {
                        id: w.id(),
                        nodes: w.refs().collect(),
                        tags: t,
                    });
                }
            }
            Element::Relation(r) => {
                let t = keep(r.tags(), |k| {
                    matches!(k, "type" | "restriction" | "restriction:motorcar")
                });
                if let Some(x) = restriction_of(
                    &t,
                    r.members().map(|m| {
                        let role = m.role().unwrap_or("");
                        (m.member_type, m.member_id, role)
                    }),
                ) {
                    restrictions.push(x);
                }
            }
            _ => {}
        })
        .map_err(|e| format!("cannot read PBF: {e}"))?;

    // Pass 2: nodes used by those ways.
    let mut needed: Vec<i64> = ways.iter().flat_map(|w| w.nodes.iter().copied()).collect();
    needed.sort_unstable();
    needed.dedup();
    let mut nodes: Vec<OsmNode> = Vec::with_capacity(needed.len());
    let mut push = |n: OsmNode| nodes.push(n);
    open()?
        .for_each(|el| match el {
            Element::Node(n) if needed.binary_search(&n.id()).is_ok() => {
                push(osm_node(n.id(), n.lon(), n.lat(), n.tags()));
            }
            Element::DenseNode(n) if needed.binary_search(&n.id()).is_ok() => {
                push(osm_node(n.id(), n.lon(), n.lat(), n.tags()));
            }
            _ => {}
        })
        .map_err(|e| format!("cannot read PBF: {e}"))?;
    drop(needed);

    Ok(finish(nodes, ways, restrictions, bounds))
}

/// Parses a turn restriction relation. `members` yields (type, id, role).
fn restriction_of<'a>(
    t: &Tags,
    members: impl Iterator<Item = (RelMemberType, i64, &'a str)>,
) -> Option<OsmRestriction> {
    if !matches!(get(t, "type"), Some("restriction" | "restriction:motorcar")) {
        return None;
    }
    let v = get(t, "restriction:motorcar").or_else(|| get(t, "restriction"))?;
    let kind = if v.starts_with("no_") {
        RestrictionKind::No
    } else if v.starts_with("only_") {
        RestrictionKind::Only
    } else {
        return None;
    };
    let (mut from, mut to, mut via_node, mut via_way) = (None, None, None, false);
    for (ty, id, role) in members {
        match (role, ty) {
            ("from", RelMemberType::Way) => from = Some(id),
            ("to", RelMemberType::Way) => to = Some(id),
            ("via", RelMemberType::Node) => via_node = Some(id),
            ("via", RelMemberType::Way) => via_way = true,
            _ => {}
        }
    }
    Some(OsmRestriction {
        kind,
        from_way: from?,
        via_node: if via_way { None } else { Some(via_node?) },
        to_way: to?,
    })
}

/// Applies the bounds and drops what nothing refers to.
fn finish(
    mut nodes: Vec<OsmNode>,
    mut ways: Vec<OsmWay>,
    mut restrictions: Vec<OsmRestriction>,
    bounds: Bounds,
) -> OsmData {
    nodes.sort_unstable_by_key(|n| n.id);
    let inside = |id: &i64| {
        nodes
            .binary_search_by_key(id, |n| n.id)
            .is_ok_and(|i| bounds.contains(nodes[i].lon, nodes[i].lat))
    };
    ways.retain(|w| w.nodes.iter().any(inside));
    let mut used = vec![false; nodes.len()];
    for w in &ways {
        for id in &w.nodes {
            if let Ok(i) = nodes.binary_search_by_key(id, |n| n.id) {
                used[i] = true;
            }
        }
    }
    let mut it = used.iter();
    nodes.retain(|_| *it.next().unwrap_or(&false));
    let mut way_ids: Vec<i64> = ways.iter().map(|w| w.id).collect();
    way_ids.sort_unstable();
    let has = |id: i64| way_ids.binary_search(&id).is_ok();
    restrictions.retain(|r| has(r.from_way) && has(r.to_way));
    OsmData {
        nodes,
        ways,
        restrictions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(p: &[(&str, &str)]) -> Tags {
        p.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn members(via: RelMemberType) -> Vec<(RelMemberType, i64, &'static str)> {
        vec![
            (RelMemberType::Way, 1, "from"),
            (RelMemberType::Way, 2, "to"),
            (via, 9, "via"),
        ]
    }

    #[test]
    fn restriction_relations() {
        let r = restriction_of(
            &t(&[("type", "restriction"), ("restriction", "no_left_turn")]),
            members(RelMemberType::Node).into_iter(),
        )
        .unwrap();
        assert_eq!(
            r,
            OsmRestriction {
                kind: RestrictionKind::No,
                from_way: 1,
                via_node: Some(9),
                to_way: 2
            }
        );
        // The car-specific key wins.
        let r = restriction_of(
            &t(&[
                ("type", "restriction"),
                ("restriction", "no_left_turn"),
                ("restriction:motorcar", "only_straight_on"),
            ]),
            members(RelMemberType::Node).into_iter(),
        )
        .unwrap();
        assert_eq!(r.kind, RestrictionKind::Only);
        let r = restriction_of(
            &t(&[("type", "restriction"), ("restriction", "no_u_turn")]),
            members(RelMemberType::Way).into_iter(),
        )
        .unwrap();
        assert_eq!(r.via_node, None);
        assert!(
            restriction_of(
                &t(&[("type", "route")]),
                members(RelMemberType::Node).into_iter()
            )
            .is_none()
        );
        assert!(
            restriction_of(
                &t(&[("type", "restriction"), ("restriction", "bogus")]),
                members(RelMemberType::Node).into_iter()
            )
            .is_none()
        );
    }

    #[test]
    fn bounds_filter_ways_nodes_and_restrictions() {
        let n = |id: i64, lon: f64| OsmNode {
            id,
            lon,
            lat: 45.0,
            tags: vec![],
        };
        let w = |id: i64, nodes: &[i64]| OsmWay {
            id,
            nodes: nodes.to_vec(),
            tags: vec![],
        };
        let b = Bounds::parse("0,40,1,50").unwrap();
        let res = |f, to| OsmRestriction {
            kind: RestrictionKind::No,
            from_way: f,
            via_node: Some(2),
            to_way: to,
        };
        let d = finish(
            vec![n(3, 5.0), n(1, 0.5), n(2, 0.6), n(4, 6.0), n(5, 7.0)],
            vec![w(10, &[1, 2, 3]), w(11, &[4, 5]), w(12, &[2, 99])],
            vec![res(10, 12), res(10, 11)],
            b,
        );
        assert_eq!(d.ways.iter().map(|w| w.id).collect::<Vec<_>>(), [10, 12]);
        assert_eq!(d.nodes.iter().map(|n| n.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(d.restrictions.len(), 1);
    }

    #[test]
    fn missing_file_error_has_no_path_data_beyond_message() {
        let e = load(
            Path::new("/nonexistent/x.pbf"),
            Bounds::parse("0,0,1,1").unwrap(),
        );
        assert!(e.is_err());
    }
}
