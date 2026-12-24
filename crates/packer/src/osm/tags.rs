// SPDX-License-Identifier: GPL-3.0-or-later
//! Tag rules: which ways cars may use, and what their tags mean.

use brumie_core::routing::{LaneDir, RoadClass};

use super::Tags;

/// Longest text and most lanes the tile format stores.
const MAX_TEXT: usize = 255;
const MAX_LANES: usize = 16;

pub fn get<'a>(tags: &'a [(String, String)], key: &str) -> Option<&'a str> {
    tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Way keys the packer reads. The reader drops all others to save memory.
pub fn is_way_key(k: &str) -> bool {
    matches!(
        k,
        "highway"
            | "area"
            | "access"
            | "motor_vehicle"
            | "vehicle"
            | "motorcar"
            | "service"
            | "oneway"
            | "junction"
            | "maxspeed"
            | "maxspeed:forward"
            | "maxspeed:backward"
            | "toll"
            | "toll:motorcar"
            | "name"
            | "ref"
            | "turn:lanes"
            | "turn:lanes:forward"
            | "turn:lanes:backward"
    )
}

/// Class and link flag of a routable `highway` value.
pub fn road_class(highway: &str) -> Option<(RoadClass, bool)> {
    let (base, link) = match highway.strip_suffix("_link") {
        Some(b) => (b, true),
        None => (highway, false),
    };
    let class = match base {
        "motorway" => RoadClass::Motorway,
        "trunk" => RoadClass::Trunk,
        "primary" => RoadClass::Primary,
        "secondary" => RoadClass::Secondary,
        "tertiary" => RoadClass::Tertiary,
        // These have no `_link` form.
        "unclassified" if !link => RoadClass::Unclassified,
        "residential" if !link => RoadClass::Residential,
        "living_street" if !link => RoadClass::LivingStreet,
        "service" if !link => RoadClass::Service,
        _ => return None,
    };
    Some((class, link))
}

/// Node keys the packer reads (signals and barriers).
pub fn is_node_key(k: &str) -> bool {
    matches!(
        k,
        "highway" | "barrier" | "access" | "motor_vehicle" | "vehicle" | "motorcar"
    )
}

/// The value of the most specific car access key present (`motorcar`,
/// `motor_vehicle`, `vehicle`, `access`).
fn car_access_value(tags: &[(String, String)]) -> Option<&str> {
    ["motorcar", "motor_vehicle", "vehicle", "access"]
        .iter()
        .find_map(|k| get(tags, k))
}

/// Access values that exclude cars.
fn excludes_cars(v: &str) -> bool {
    matches!(
        v,
        "no" | "private" | "agricultural" | "forestry" | "delivery" | "permit" | "emergency"
    )
}

/// May cars use this way? The most specific access key present wins
/// (`motorcar`, `motor_vehicle`, `vehicle`, `access`). Values that exclude
/// cars: no, private, agricultural, forestry, delivery, permit, emergency.
pub fn car_access(tags: &[(String, String)]) -> bool {
    !car_access_value(tags).is_some_and(excludes_cars)
}

/// Does this node stop cars? Only `barrier` nodes can. A car access tag on
/// the node decides when present (same keys and values as [`car_access`]), so
/// a gate with `access=private` stops cars and a bollard with
/// `motor_vehicle=yes` does not. Without one, bollards, blocks, chains,
/// cycle barriers and jersey barriers stop cars; gates and other barriers
/// don't.
pub fn barrier_blocks(tags: &[(String, String)]) -> bool {
    let Some(barrier) = get(tags, "barrier") else {
        return false;
    };
    match car_access_value(tags) {
        Some(v) => excludes_cars(v),
        None => matches!(
            barrier,
            "bollard" | "block" | "chain" | "cycle_barrier" | "jersey_barrier"
        ),
    }
}

/// Parses a `maxspeed` value to km/h; 0 means unknown.
pub fn parse_maxspeed(v: &str) -> u8 {
    let v = v.trim();
    let named = match v {
        "FR:urban" => Some(50),
        "FR:rural" => Some(80),
        "FR:motorway" => Some(130),
        "FR:zone30" => Some(30),
        "walk" => Some(6),
        _ => None,
    };
    if let Some(n) = named {
        return n;
    }
    let (num, mph) = if let Some(n) = v.strip_suffix("mph") {
        (n.trim(), true)
    } else if let Some(n) = v.strip_suffix("km/h") {
        (n.trim(), false)
    } else {
        (v, false)
    };
    let Ok(n) = num.parse::<f64>() else {
        return 0;
    };
    let kmh = if mph { n * 1.609_344 } else { n }.round();
    if (1.0..=250.0).contains(&kmh) {
        kmh as u8
    } else {
        0
    }
}

/// Default travel speed of a class, in km/h.
pub fn default_speed(class: RoadClass, link: bool) -> u8 {
    match (class, link) {
        (RoadClass::Motorway, false) => 120,
        (RoadClass::Trunk, false) => 100,
        (RoadClass::Primary, false) => 80,
        (RoadClass::Secondary, false) => 70,
        (RoadClass::Tertiary, false) => 60,
        (RoadClass::Unclassified, _) => 50,
        (RoadClass::Residential, _) => 30,
        (RoadClass::LivingStreet, _) => 10,
        (RoadClass::Service, _) => 15,
        (RoadClass::Motorway, true) => 60,
        (RoadClass::Trunk, true) => 50,
        (_, true) => 40,
    }
}

/// Travel speed: the limit if known, capped by the class default, `5..=130`.
pub fn travel_speed(class: RoadClass, link: bool, limit: u8) -> u8 {
    let d = default_speed(class, link);
    let s = if limit > 0 { limit.min(d) } else { d };
    s.clamp(5, 130)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WayOneway {
    Both,
    Forward,
    Backward,
}

/// Oneway rules: explicit tag first, then implied by class and junction.
pub fn oneway(tags: &[(String, String)], class: RoadClass) -> WayOneway {
    match get(tags, "oneway") {
        Some("yes" | "1" | "true") => return WayOneway::Forward,
        Some("-1") => return WayOneway::Backward,
        Some("no") => return WayOneway::Both,
        _ => {}
    }
    let implied = (class == RoadClass::Motorway)
        || matches!(get(tags, "junction"), Some("roundabout" | "circular"));
    if implied {
        WayOneway::Forward
    } else {
        WayOneway::Both
    }
}

/// Lane direction bits for one `turn:lanes` value, left to right.
/// Empty or `none` lanes count as through. Returns empty if there are more
/// lanes than the format stores.
pub fn parse_turn_lanes(v: &str) -> Vec<u16> {
    let lanes: Vec<u16> = v
        .split('|')
        .map(|lane| {
            let mut bits = 0;
            for t in lane.split(';') {
                bits |= match t.trim() {
                    "left" => LaneDir::LEFT,
                    "slight_left" => LaneDir::SLIGHT_LEFT,
                    "sharp_left" => LaneDir::SHARP_LEFT,
                    "through" => LaneDir::THROUGH,
                    "right" => LaneDir::RIGHT,
                    "slight_right" => LaneDir::SLIGHT_RIGHT,
                    "sharp_right" => LaneDir::SHARP_RIGHT,
                    "reverse" => LaneDir::REVERSE,
                    "merge_to_left" => LaneDir::MERGE_LEFT,
                    "merge_to_right" => LaneDir::MERGE_RIGHT,
                    _ => 0,
                };
            }
            if bits == 0 { LaneDir::THROUGH } else { bits }
        })
        .collect();
    if lanes.len() > MAX_LANES {
        Vec::new()
    } else {
        lanes
    }
}

/// Everything the graph needs from the tags of one routable way.
#[derive(Clone, Debug, PartialEq)]
pub struct WayTags {
    pub class: RoadClass,
    pub link: bool,
    pub oneway: WayOneway,
    pub roundabout: bool,
    pub toll: bool,
    /// Per direction, 0 = along the way, 1 = against it.
    pub speed_kmh: [u8; 2],
    pub speed_limit_kmh: [u8; 2],
    pub name: String,
    pub road_ref: String,
    pub lanes: [Vec<u16>; 2],
}

fn clip(s: &str) -> String {
    let mut end = s.len().min(MAX_TEXT);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// `None` when the way is not routable for cars.
pub fn parse_way(tags: &Tags) -> Option<WayTags> {
    let (class, link) = road_class(get(tags, "highway")?)?;
    // `oneway=reversible` changes direction during the day: no fixed
    // direction is safe, so cars never route on it.
    if get(tags, "area") == Some("yes")
        || get(tags, "service") == Some("emergency_access")
        || get(tags, "oneway") == Some("reversible")
        || !car_access(tags)
    {
        return None;
    }
    let ow = oneway(tags, class);
    let all = get(tags, "maxspeed").map_or(0, parse_maxspeed);
    let dir = |key: &str| get(tags, key).map_or(all, parse_maxspeed);
    let speed_limit_kmh = [dir("maxspeed:forward"), dir("maxspeed:backward")];
    let speed_kmh = [
        travel_speed(class, link, speed_limit_kmh[0]),
        travel_speed(class, link, speed_limit_kmh[1]),
    ];
    let lane_tag = |key: &str| get(tags, key).map(parse_turn_lanes);
    let both = lane_tag("turn:lanes");
    let fwd = lane_tag("turn:lanes:forward");
    let bwd = lane_tag("turn:lanes:backward");
    // On a oneway, plain `turn:lanes` describes the travel direction.
    let lanes = match ow {
        WayOneway::Forward => [fwd.or(both).unwrap_or_default(), Vec::new()],
        WayOneway::Backward => [Vec::new(), bwd.or(both).unwrap_or_default()],
        WayOneway::Both => [fwd.unwrap_or_default(), bwd.unwrap_or_default()],
    };
    Some(WayTags {
        class,
        link,
        oneway: ow,
        roundabout: matches!(get(tags, "junction"), Some("roundabout" | "circular")),
        toll: get(tags, "toll") == Some("yes") || get(tags, "toll:motorcar") == Some("yes"),
        speed_kmh,
        speed_limit_kmh,
        name: get(tags, "name").map(clip).unwrap_or_default(),
        road_ref: get(tags, "ref").map(clip).unwrap_or_default(),
        lanes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn maxspeed_parsing() {
        for (s, kmh) in [
            ("50", 50),
            ("30 mph", 48),
            ("FR:rural", 80),
            ("FR:urban", 50),
            ("FR:motorway", 130),
            ("FR:zone30", 30),
            ("walk", 6),
            ("none", 0),
            ("signals", 0),
            ("50;70", 0),
            ("0", 0),
            ("9999", 0),
            ("", 0),
        ] {
            assert_eq!(parse_maxspeed(s), kmh, "{s}");
        }
    }

    #[test]
    fn oneway_rules() {
        let r = RoadClass::Residential;
        let m = RoadClass::Motorway;
        assert_eq!(
            oneway(&t(&[("junction", "roundabout")]), r),
            WayOneway::Forward
        );
        assert_eq!(
            oneway(&t(&[("junction", "circular")]), r),
            WayOneway::Forward
        );
        assert_eq!(oneway(&t(&[("oneway", "-1")]), r), WayOneway::Backward);
        assert_eq!(oneway(&t(&[("oneway", "yes")]), r), WayOneway::Forward);
        assert_eq!(oneway(&t(&[]), m), WayOneway::Forward);
        assert_eq!(oneway(&t(&[]), m), WayOneway::Forward);
        assert_eq!(oneway(&t(&[("oneway", "no")]), m), WayOneway::Both);
        assert_eq!(
            oneway(&t(&[("oneway", "no"), ("junction", "roundabout")]), r),
            WayOneway::Both
        );
        assert_eq!(oneway(&t(&[]), r), WayOneway::Both);
    }

    #[test]
    fn private_access_excluded() {
        let base = [("highway", "residential")];
        assert!(parse_way(&t(&base)).is_some());
        let mut a = base.to_vec();
        a.extend([("access", "yes"), ("motorcar", "private")]);
        assert!(parse_way(&t(&a)).is_none());
        // The most specific key wins in both directions.
        assert!(
            parse_way(&t(&[
                ("highway", "service"),
                ("access", "no"),
                ("motorcar", "yes")
            ]))
            .is_some()
        );
        assert!(parse_way(&t(&[("highway", "service"), ("motor_vehicle", "no")])).is_none());
        assert!(
            parse_way(&t(&[
                ("highway", "service"),
                ("access", "private"),
                ("motor_vehicle", "destination")
            ]))
            .is_some()
        );
    }

    #[test]
    fn access_key_precedence_and_values() {
        let ok = |extra: &[(&str, &str)]| {
            let mut a = vec![("highway", "residential")];
            a.extend_from_slice(extra);
            parse_way(&t(&a)).is_some()
        };
        assert!(!ok(&[("vehicle", "no")]));
        assert!(!ok(&[("access", "no"), ("motor_vehicle", "agricultural")]));
        assert!(ok(&[("access", "no"), ("motorcar", "yes")]));
        assert!(!ok(&[("access", "yes"), ("motorcar", "private")]));
        assert!(ok(&[("vehicle", "no"), ("motorcar", "destination")]));
        assert!(ok(&[("vehicle", "no"), ("motor_vehicle", "yes")]));
        for v in [
            "no",
            "private",
            "agricultural",
            "forestry",
            "delivery",
            "permit",
            "emergency",
        ] {
            assert!(!ok(&[("access", v)]), "{v}");
        }
        for v in [
            "yes",
            "destination",
            "customers",
            "designated",
            "permissive",
        ] {
            assert!(ok(&[("access", v)]), "{v}");
        }
    }

    #[test]
    fn barriers() {
        let blocks = |p: &[(&str, &str)]| barrier_blocks(&t(p));
        for b in [
            "bollard",
            "block",
            "chain",
            "cycle_barrier",
            "jersey_barrier",
        ] {
            assert!(blocks(&[("barrier", b)]), "{b}");
        }
        assert!(!blocks(&[("barrier", "gate")]));
        assert!(!blocks(&[("barrier", "lift_gate")]));
        assert!(blocks(&[("barrier", "gate"), ("access", "private")]));
        assert!(blocks(&[("barrier", "lift_gate"), ("motor_vehicle", "no")]));
        assert!(!blocks(&[("barrier", "bollard"), ("motor_vehicle", "yes")]));
        // The most specific key wins, as for ways.
        assert!(!blocks(&[
            ("barrier", "gate"),
            ("access", "private"),
            ("motorcar", "yes")
        ]));
        assert!(blocks(&[
            ("barrier", "bollard"),
            ("access", "yes"),
            ("motor_vehicle", "no")
        ]));
        // Access tags without a barrier don't cut.
        assert!(!blocks(&[("access", "no")]));
        assert!(!blocks(&[("highway", "traffic_signals")]));
    }

    #[test]
    fn excluded_ways() {
        for p in [
            vec![("highway", "footway")],
            vec![("highway", "track")],
            vec![("highway", "residential"), ("area", "yes")],
            vec![("highway", "service"), ("service", "emergency_access")],
            vec![("highway", "residential_link")],
            vec![("highway", "primary"), ("oneway", "reversible")],
            vec![("highway", "motorway"), ("oneway", "reversible")],
            vec![],
        ] {
            assert!(parse_way(&t(&p)).is_none(), "{p:?}");
        }
    }

    #[test]
    fn classes_links_and_speeds() {
        let w = parse_way(&t(&[("highway", "motorway_link")])).unwrap();
        assert_eq!(
            (w.class, w.link, w.oneway),
            (RoadClass::Motorway, true, WayOneway::Forward)
        );
        assert_eq!(w.speed_kmh, [60, 60]);
        let w = parse_way(&t(&[("highway", "primary_link"), ("maxspeed", "30")])).unwrap();
        assert_eq!((w.class, w.link), (RoadClass::Primary, true));
        assert_eq!((w.speed_kmh, w.speed_limit_kmh), ([30, 30], [30, 30]));
        // A limit above the class default does not raise the travel speed.
        let w = parse_way(&t(&[("highway", "residential"), ("maxspeed", "50")])).unwrap();
        assert_eq!((w.speed_kmh, w.speed_limit_kmh), ([30, 30], [50, 50]));
        let w = parse_way(&t(&[
            ("highway", "primary"),
            ("maxspeed:forward", "80"),
            ("maxspeed:backward", "50"),
        ]))
        .unwrap();
        assert_eq!((w.speed_kmh, w.speed_limit_kmh), ([80, 50], [80, 50]));
        let w = parse_way(&t(&[("highway", "living_street"), ("maxspeed", "walk")])).unwrap();
        assert_eq!(w.speed_kmh, [6, 6]);
    }

    #[test]
    fn toll_name_ref() {
        let w = parse_way(&t(&[
            ("highway", "motorway"),
            ("toll", "yes"),
            ("name", "A71"),
            ("ref", "A 71"),
        ]))
        .unwrap();
        assert!(w.toll);
        assert_eq!((w.name.as_str(), w.road_ref.as_str()), ("A71", "A 71"));
        assert!(
            parse_way(&t(&[("highway", "primary"), ("toll:motorcar", "yes")]))
                .unwrap()
                .toll
        );
        assert!(!parse_way(&t(&[("highway", "primary")])).unwrap().toll);
        let long = "é".repeat(200);
        let w = parse_way(&t(&[("highway", "primary"), ("name", &long)])).unwrap();
        assert!(w.name.len() <= 255 && w.name.chars().all(|c| c == 'é'));
    }

    #[test]
    fn turn_lanes() {
        assert_eq!(
            parse_turn_lanes("left|through;right|"),
            vec![
                LaneDir::LEFT,
                LaneDir::THROUGH | LaneDir::RIGHT,
                LaneDir::THROUGH
            ]
        );
        assert!(parse_turn_lanes(&"left|".repeat(17)).is_empty());
        let w = parse_way(&t(&[
            ("highway", "primary"),
            ("turn:lanes:forward", "left|through"),
            ("turn:lanes:backward", "through|right"),
        ]))
        .unwrap();
        assert_eq!(w.lanes[0], vec![LaneDir::LEFT, LaneDir::THROUGH]);
        assert_eq!(w.lanes[1], vec![LaneDir::THROUGH, LaneDir::RIGHT]);
        // Oneway: plain turn:lanes goes with the travel direction.
        let w = parse_way(&t(&[
            ("highway", "primary"),
            ("oneway", "-1"),
            ("turn:lanes", "left|through"),
        ]))
        .unwrap();
        assert!(w.lanes[0].is_empty());
        assert_eq!(w.lanes[1], vec![LaneDir::LEFT, LaneDir::THROUGH]);
    }
}
