// SPDX-License-Identifier: GPL-3.0-or-later
//! What the map shows and where its camera goes while browsing (no trip):
//! the position, the picked point, category pins and planned routes.
//!
//! The UI thread queues a [`BrowseRequest`]; the render thread takes it into
//! its [`Browse`]. Nothing here logs, and no `Debug` prints a position.

use brumie_core::geo::{LonLat, WorldPoint, project};
use brumie_core::labels::LabelKind;
use brumie_core::style::{LabelPalette, OverlayColors};
use brumie_core::view::{Camera, CameraPose};
use brumie_host::PlanView;
use brumie_render_wgpu::{
    MIN_ACCURACY_RADIUS_PX, MapOverlay, PlacePin, PositionDot, TappedLabel, place_pin_box,
};
use std::fmt;
use std::sync::Arc;

use crate::map::ScreenRect;
use crate::nav::{GeoPoint, Position};
use crate::plan::RoutePlan;
use crate::search::{MapLabel, PlaceIcon};

/// Pins shown at most; the rest of a list is left out.
pub(crate) const MAX_PINS: usize = 100;
/// How far beside a pin or a label a tap still hits it, in logical px.
pub(crate) const TAP_SLOP_PX: f32 = 8.0;
/// Lowest zoom at a point the camera goes to.
const POINT_ZOOM: f64 = 16.0;
/// Lowest zoom at the position after a recenter.
const RECENTER_ZOOM: f64 = 15.0;
const FIT_MAX_ZOOM: f64 = 17.0;
const FIT_PADDING_PX: f64 = 24.0;
/// A camera move further than this many screen widths jumps.
const JUMP_SCREENS: f64 = 3.0;
/// A change of the position or its accuracy disc smaller than this, in
/// logical px, is not drawn.
const STILL_PX: f64 = 1.0;
const EARTH_CIRCUMFERENCE_M: f64 = 40_075_016.686;

/// A place of the category shown.
#[derive(Clone, Copy, PartialEq, uniffi::Record)]
pub struct MapPin {
    pub place: GeoPoint,
    pub icon: PlaceIcon,
}

impl fmt::Debug for MapPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MapPin(<hidden>)")
    }
}

/// What is under a tap.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum MapHit {
    /// The pin at `index` of the list shown.
    Pin {
        index: u32,
    },
    Label {
        label: MapLabel,
    },
}

/// Browsing calls since the last frame: the last one of each kind.
#[derive(Default)]
pub(crate) struct BrowseRequest {
    pub point: Option<Option<GeoPoint>>,
    pub pins: Option<Vec<MapPin>>,
    pub plan: Option<Option<PlanRequest>>,
    pub camera: Option<CameraMove>,
}

pub(crate) struct PlanRequest {
    pub plan: Arc<RoutePlan>,
    pub selected: usize,
    /// One text per card.
    pub tags: Vec<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum CameraMove {
    GoTo {
        at: WorldPoint,
        free: ScreenRect,
    },
    Fit {
        min: WorldPoint,
        max: WorldPoint,
        free: ScreenRect,
    },
    FitPlan {
        free: ScreenRect,
    },
    /// To the latest position; during a trip, follow mode on again.
    Recenter,
}

fn finite(p: GeoPoint) -> bool {
    p.lon.is_finite() && p.lat.is_finite()
}

impl CameraMove {
    /// `None` for a point that is not finite.
    pub(crate) fn go_to(at: GeoPoint, free: ScreenRect) -> Option<CameraMove> {
        finite(at).then(|| CameraMove::GoTo {
            at: project(at.into()),
            free,
        })
    }

    /// `None` without any finite point.
    pub(crate) fn fit(points: &[GeoPoint], free: ScreenRect) -> Option<CameraMove> {
        let mut points = points.iter().filter(|p| finite(**p));
        let first = project((*points.next()?).into());
        let (min, max) = points.fold((first, first), |(min, max), &p| {
            let p = project(p.into());
            (
                WorldPoint {
                    x: min.x.min(p.x),
                    y: min.y.min(p.y),
                },
                WorldPoint {
                    x: max.x.max(p.x),
                    y: max.y.max(p.y),
                },
            )
        });
        Some(CameraMove::Fit { min, max, free })
    }
}

/// The browsing content, on the render thread.
#[derive(Default)]
pub(crate) struct Browse {
    point: Option<WorldPoint>,
    pins: Vec<(WorldPoint, PlaceIcon)>,
    plan: Option<ShownPlan>,
    /// The content changed since `drawn`.
    changed: bool,
    /// What the last overlay was made for; `None` before the first and
    /// while a trip hides it.
    drawn: Option<DrawnFor>,
}

struct ShownPlan {
    plan: Arc<RoutePlan>,
    /// Of the plan's first `cards` cards.
    view: PlanView,
    cards: usize,
    selected: usize,
    tags: Vec<String>,
}

struct DrawnFor {
    camera: Camera,
    dark: bool,
    position: Option<PositionDot>,
}

impl Browse {
    /// Takes new content. The plan given back must be dropped without any
    /// lock held: its last handle cancels its search.
    #[must_use]
    pub(crate) fn take(
        &mut self,
        point: Option<Option<GeoPoint>>,
        pins: Option<Vec<MapPin>>,
        plan: Option<Option<PlanRequest>>,
    ) -> Option<Arc<RoutePlan>> {
        if let Some(point) = point {
            let point = point.filter(|p| finite(*p)).map(|p| project(p.into()));
            self.changed |= point != self.point;
            self.point = point;
        }
        if let Some(pins) = pins {
            let pins: Vec<_> = pins
                .iter()
                .map(|p| (project(p.place.into()), p.icon))
                .collect();
            self.changed |= pins != self.pins;
            self.pins = pins;
        }
        match (plan?, &mut self.plan) {
            (Some(new), Some(shown)) if Arc::ptr_eq(&new.plan, &shown.plan) => {
                self.changed |= new.selected != shown.selected || new.tags != shown.tags;
                shown.selected = new.selected;
                shown.tags = new.tags;
                Some(new.plan)
            }
            (new, shown) => {
                self.changed |= new.is_some() || shown.is_some();
                let new = new.map(|r| ShownPlan {
                    plan: r.plan,
                    view: PlanView::new(&[]),
                    cards: 0,
                    selected: r.selected,
                    tags: r.tags,
                });
                std::mem::replace(shown, new).map(|p| p.plan)
            }
        }
    }

    /// Takes the cards found since the last call.
    pub(crate) fn refresh_plan(&mut self) {
        if let Some(p) = &mut self.plan
            && let Some(cards) = p.plan.cards_unless(p.cards)
        {
            // Built from a copy: the plan's lock is free again.
            p.view = PlanView::new(&cards);
            p.cards = cards.len();
            self.changed = true;
        }
    }

    /// A trip hides the overlay; the next [`Self::step`] makes it again.
    pub(crate) fn hide(&mut self) {
        self.drawn = None;
    }

    /// The pose `m` leads to, from a camera at (or on its way to) `base`;
    /// `None` when there is nowhere to go.
    pub(crate) fn target(
        &self,
        m: CameraMove,
        camera: &Camera,
        base: CameraPose,
        position: Option<LonLat>,
    ) -> Option<CameraPose> {
        let fit = |min, max, free: ScreenRect| {
            camera.pose_to_fit(min, max, free.to_box(), FIT_PADDING_PX, FIT_MAX_ZOOM)
        };
        match m {
            CameraMove::GoTo { at, free } => {
                let mut c = *camera;
                c.set_pose(CameraPose {
                    zoom: base.zoom.max(POINT_ZOOM),
                    ..base
                });
                let [x0, y0, x1, y1] =
                    free.usable()
                        .unwrap_or([0.0, 0.0, c.width as f32, c.height as f32]);
                c.center = c.center_for(at, [(x0 + x1) / 2.0, (y0 + y1) / 2.0]);
                Some(c.pose())
            }
            CameraMove::Fit { min, max, free } => Some(fit(min, max, free)),
            CameraMove::FitPlan { free } => {
                let (min, max) = self.plan.as_ref()?.view.bounds()?;
                Some(fit(min, max, free))
            }
            CameraMove::Recenter => Some(CameraPose {
                center: project(position.filter(|p| finite((*p).into()))?),
                zoom: base.zoom.max(RECENTER_ZOOM),
                bearing_deg: 0.0,
                pitch_deg: 0.0,
            }),
        }
    }

    /// Makes this frame's overlay into `out` when it is not the last one's.
    /// Returns whether the frame must be drawn for it: lines cut anew for a
    /// moved camera need no frame of their own.
    pub(crate) fn step(
        &mut self,
        camera: &Camera,
        dark: bool,
        palette: &LabelPalette,
        position: Option<Position>,
        out: &mut Option<MapOverlay>,
    ) -> bool {
        let mut position = position.map(|p| PositionDot {
            pos: project(p.pos),
            accuracy_m: p.accuracy_m,
            fresh: p.fresh,
        });
        let mut changed = self.changed;
        let mut moved = false;
        match &self.drawn {
            Some(d) => {
                match (&d.position, &position) {
                    // Kept, so that small steps add up.
                    (Some(old), Some(new)) if looks_same(old, new, camera) => {
                        position = d.position;
                    }
                    (None, None) => {}
                    _ => changed = true,
                }
                changed |= d.dark != dark;
                moved = d.camera != *camera;
            }
            None => changed = true,
        }
        self.changed = false;
        self.drawn = Some(DrawnFor {
            camera: *camera,
            dark,
            position,
        });
        if changed || (moved && self.plan.is_some()) {
            *out = Some(self.overlay(camera, dark, palette));
        }
        changed
    }

    /// The overlay as of the last [`Self::step`], for `camera`.
    pub(crate) fn overlay(
        &self,
        camera: &Camera,
        dark: bool,
        palette: &LabelPalette,
    ) -> MapOverlay {
        let (lines, tags) = self.plan.as_ref().map_or_else(Default::default, |p| {
            p.view.overlay(p.selected, &p.tags, camera)
        });
        let colors = if dark {
            OverlayColors::NIGHT
        } else {
            OverlayColors::DAY
        };
        MapOverlay {
            lines,
            puck: None,
            pin: self.point,
            nav_color: colors.route,
            position: self.drawn.as_ref().and_then(|d| d.position),
            pins: self
                .pins
                .iter()
                .map(|&(pos, icon)| PlacePin {
                    pos,
                    // `PlaceIcon` has the order of `PoiClass`.
                    color: palette.icon_fill[icon as usize],
                })
                .collect(),
            tags,
        }
    }

    /// The first pin within `slop_px` (screen px) of `at`.
    pub(crate) fn pin_at(&self, camera: &Camera, at: [f32; 2], slop_px: f32) -> Option<u32> {
        let i = self.pins.iter().position(|&(pos, _)| {
            place_pin_box(camera, pos).is_some_and(|[x0, y0, x1, y1]| {
                (x0 - slop_px..=x1 + slop_px).contains(&at[0])
                    && (y0 - slop_px..=y1 + slop_px).contains(&at[1])
            })
        })?;
        u32::try_from(i).ok()
    }
}

/// `a` and `b` are drawn less than [`STILL_PX`] apart.
fn looks_same(a: &PositionDot, b: &PositionDot, camera: &Camera) -> bool {
    let px_per_unit = 256.0 * camera.pose().zoom.exp2();
    let radius = |d: &PositionDot| {
        if !d.accuracy_m.is_finite() {
            return 0.0;
        }
        let lat = brumie_core::geo::unproject(d.pos).lat.to_radians();
        (f64::from(d.accuracy_m) / (EARTH_CIRCUMFERENCE_M * lat.cos()) * px_per_unit)
            .max(f64::from(MIN_ACCURACY_RADIUS_PX))
    };
    a.fresh == b.fresh
        && (a.pos.x - b.pos.x).hypot(a.pos.y - b.pos.y) * px_per_unit < STILL_PX
        && (radius(a) - radius(b)).abs() < STILL_PX
}

/// Whether a camera moving to `to` crosses more than [`JUMP_SCREENS`].
pub(crate) fn is_far(camera: &Camera, to: &CameraPose) -> bool {
    let [x, y] = camera.world_to_local(to.center);
    x.hypot(y) > JUMP_SCREENS * f64::from(camera.width)
}

/// A label the renderer found, as the app gets it.
pub(crate) fn map_label(l: TappedLabel) -> MapLabel {
    MapLabel {
        town: matches!(
            l.kind,
            LabelKind::City | LabelKind::Town | LabelKind::Village
        ),
        area: l.kind == LabelKind::Neighbourhood,
        icon: match l.kind {
            LabelKind::Poi(class) => class.into(),
            _ => PlaceIcon::Other,
        },
        text: l.text,
        place: brumie_core::geo::unproject(l.pos).into(),
        feature_id: l.feature_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brumie_core::labels::PoiClass;

    #[test]
    fn tapped_labels_keep_their_kind() {
        let label = |kind| {
            map_label(TappedLabel {
                kind,
                text: String::new(),
                pos: WorldPoint { x: 0.5, y: 0.5 },
                feature_id: Some(7),
            })
        };
        for kind in [LabelKind::City, LabelKind::Town, LabelKind::Village] {
            let l = label(kind);
            assert!(l.town && !l.area);
        }
        let l = label(LabelKind::Neighbourhood);
        assert!(l.area && !l.town);
        // Unnamed: still a label.
        let l = label(LabelKind::Poi(PoiClass::Fuel));
        assert!(!l.town && !l.area && l.icon == PlaceIcon::Fuel);
        assert!(l.text.is_empty() && l.feature_id == Some(7));
        assert!(l.place.lon.abs() < 1e-9 && l.place.lat.abs() < 1e-9);
    }

    #[test]
    fn browse_debug_hides_places() {
        let place = GeoPoint {
            lon: 3.0822,
            lat: 45.7772,
        };
        let pin = MapPin {
            place,
            icon: PlaceIcon::Fuel,
        };
        let hit = MapHit::Label {
            label: MapLabel {
                town: false,
                area: false,
                icon: PlaceIcon::Fuel,
                text: "Total".into(),
                place,
                feature_id: Some(991),
            },
        };
        let text = format!("{pin:?} {hit:?}");
        assert!(text.contains("<hidden>"));
        for secret in ["3.08", "45.7", "Total", "991", "Fuel"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
