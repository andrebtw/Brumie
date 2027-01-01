// SPDX-License-Identifier: GPL-3.0-or-later
//! Route choices for the route selector: a [`RoutePlan`] fills up card by
//! card while the routing thread searches.
//!
//! # Locks
//!
//! A plan's `found` and `inbox` are taken after the navigator's lock or
//! `folding`, or alone, only to copy or move handles, and never held while
//! calling anything else: the render thread takes `found`. Waiting on
//! `found` holds no other lock. The navigator hands the routing answers over
//! under its lock ([`RoutePlan::push`]) and folds them after releasing it
//! ([`RoutePlan::fold`], under `folding`): comparing routes and making the
//! map's lines takes milliseconds on long ones, on the routing thread that
//! brought the answer. The navigator keeps only a `Weak` to the plan: a
//! plan nobody holds any more cancels its search.
//!
//! Nothing here logs, and the `Debug` of [`RoutePlan`] prints `<hidden>`.

use brumie_core::geo::LonLat;
use brumie_core::nav::Trip;
use brumie_core::routing::{Route, RouteCard, RouteOptions, RouteType, add_choice};
use brumie_host::{LoadedPack, PlanView, RoutingWorkers};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};

use crate::nav::{NavError, PlannedRoute, drop_elsewhere, lock};

/// A route type. Mirrors core's `RouteType`, same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum RouteKind {
    Fastest,
    Eco,
    Shortest,
    Simplest,
}

impl From<RouteType> for RouteKind {
    fn from(t: RouteType) -> Self {
        match t {
            RouteType::Fastest => RouteKind::Fastest,
            RouteType::Eco => RouteKind::Eco,
            RouteType::Shortest => RouteKind::Shortest,
            RouteType::Simplest => RouteKind::Simplest,
        }
    }
}

/// What a route may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TripOptions {
    pub tolls_allowed: bool,
    pub highways_allowed: bool,
}

impl From<RouteOptions> for TripOptions {
    fn from(o: RouteOptions) -> Self {
        TripOptions {
            tolls_allowed: o.tolls_allowed,
            highways_allowed: o.highways_allowed,
        }
    }
}

impl From<TripOptions> for RouteOptions {
    fn from(o: TripOptions) -> Self {
        RouteOptions {
            tolls_allowed: o.tolls_allowed,
            highways_allowed: o.highways_allowed,
        }
    }
}

/// One route to choose.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct RouteCardInfo {
    /// Every type that gave this route (never empty); the first one names it.
    pub kinds: Vec<RouteKind>,
    pub length_m: f64,
    pub duration_s: f64,
    pub uses_tolls: bool,
    /// Fuel saved against the Fastest card; 0 if none.
    pub fuel_saved_l: f64,
}

/// How far a plan is.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PlanState {
    /// Rises with every change; the first one is 1.
    pub version: u32,
    /// No further card comes.
    pub done: bool,
    pub cards: Vec<RouteCardInfo>,
}

/// The routes from one point to another, as they are found.
#[derive(uniffi::Object)]
pub struct RoutePlan {
    /// The routing job's.
    id: u64,
    to: LonLat,
    options: RouteOptions,
    pack: Weak<LoadedPack>,
    workers: Weak<RoutingWorkers>,
    /// Answers still to fold, oldest first.
    inbox: Mutex<VecDeque<Answer>>,
    /// Held while folding: both routing threads may, and the answers must
    /// stay in order.
    folding: Mutex<()>,
    found: Mutex<Found>,
    /// Wakes `wait_change`.
    changed: Condvar,
    /// Test only: times a `wait_change` found nothing new, and waits.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicUsize,
}

/// What the routing threads found.
enum Answer {
    Route(RouteType, Route),
    /// Every type was searched; the error when none gave a route.
    Done(Option<NavError>),
}

struct Found {
    version: u32,
    done: bool,
    cards: Arc<Vec<RouteCard>>,
    /// What the map shows of `cards`.
    view: Arc<PlanView>,
    /// Why the plan ended without all its routes. Final.
    error: Option<NavError>,
}

impl Found {
    fn state(&self) -> PlanState {
        let fastest_l = self
            .cards
            .iter()
            .find(|c| c.types.contains(&RouteType::Fastest))
            .map(|c| c.route.fuel_l);
        PlanState {
            version: self.version,
            done: self.done,
            cards: self
                .cards
                .iter()
                .map(|c| RouteCardInfo {
                    kinds: c.types.iter().map(|&t| t.into()).collect(),
                    length_m: c.route.length_m,
                    duration_s: c.route.duration_s,
                    uses_tolls: c.route.uses_tolls,
                    fuel_saved_l: fastest_l.map_or(0.0, |l| (l - c.route.fuel_l).max(0.0)),
                })
                .collect(),
        }
    }
}

impl fmt::Debug for RoutePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RoutePlan(<hidden>)")
    }
}

impl RoutePlan {
    /// The plan of the `Choices` job `id`, still to be submitted to
    /// `workers`.
    pub(crate) fn new(
        id: u64,
        to: LonLat,
        options: RouteOptions,
        pack: Weak<LoadedPack>,
        workers: Weak<RoutingWorkers>,
    ) -> Arc<RoutePlan> {
        Arc::new(RoutePlan {
            id,
            to,
            options,
            pack,
            workers,
            inbox: Mutex::default(),
            folding: Mutex::new(()),
            found: Mutex::new(Found {
                version: 0,
                done: false,
                cards: Arc::default(),
                view: Arc::new(PlanView::new(&[])),
                error: None,
            }),
            changed: Condvar::new(),
            #[cfg(test)]
            waits: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Queues the route found for `t`. [`Self::fold`] must follow.
    pub(crate) fn push(&self, t: RouteType, route: Route) {
        lock(&self.inbox).push_back(Answer::Route(t, route));
    }

    /// Queues the end: every type was searched; `error` when none gave a
    /// route. [`Self::fold`] must follow.
    pub(crate) fn finish(&self, error: Option<NavError>) {
        lock(&self.inbox).push_back(Answer::Done(error));
    }

    /// Makes cards, and the map's lines, of the queued answers. Takes
    /// milliseconds on long routes: call it without any lock, never on the
    /// UI or render thread.
    pub(crate) fn fold(&self) {
        let _in_order = lock(&self.folding);
        loop {
            // The lock is free again after this statement.
            let next = lock(&self.inbox).pop_front();
            match next {
                Some(Answer::Route(t, route)) => self.add(t, route),
                Some(Answer::Done(error)) => self.change(|f| {
                    f.done = true;
                    f.error = error;
                }),
                None => return,
            }
        }
    }

    /// Adds one route, from a copy of the cards: the ones there stay
    /// readable meanwhile. Under `folding`.
    fn add(&self, t: RouteType, route: Route) {
        let (old, old_view) = {
            let found = lock(&self.found);
            if found.error.is_some() {
                return;
            }
            (found.cards.clone(), found.view.clone())
        };
        let mut cards = Vec::clone(&old);
        add_choice(&mut cards, t, route);
        // A type joining a card changes nothing on the map.
        let view = if cards.len() == old.len() {
            old_view.clone()
        } else {
            Arc::new(PlanView::new(&cards))
        };
        let cards = Arc::new(cards);
        self.change(|f| {
            f.cards = cards;
            f.view = view;
        });
        // `old` and `old_view` are freed here, after the lock.
    }

    /// Ends the plan early: every `wait_change` fails with `why` from now on.
    pub(crate) fn end(&self, why: NavError) {
        self.change(|f| f.error = Some(why));
    }

    /// What the map shows of the cards found so far: another one after
    /// every new card.
    pub(crate) fn view(&self) -> Arc<PlanView> {
        lock(&self.found).view.clone()
    }

    /// Runs `change` unless the plan failed or was ended, and wakes the
    /// waiting calls.
    fn change(&self, change: impl FnOnce(&mut Found)) {
        let mut found = lock(&self.found);
        if found.error.is_some() {
            return;
        }
        change(&mut found);
        found.version += 1;
        drop(found);
        self.changed.notify_all();
    }
}

#[uniffi::export]
impl RoutePlan {
    /// Blocks until the version is no longer `seen` (0: the first change),
    /// but not once the plan is done. Call it off the UI thread. Fails
    /// without any route, when a newer plan or [`Self::cancel`] ended this
    /// one (`Superseded`) and when the navigator was closed (`Closed`).
    pub fn wait_change(&self, seen: u32) -> Result<PlanState, NavError> {
        let found = self
            .changed
            .wait_while(lock(&self.found), |f| {
                let nothing_new = f.version == seen && !f.done && f.error.is_none();
                #[cfg(test)]
                if nothing_new {
                    self.waits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                nothing_new
            })
            .unwrap_or_else(PoisonError::into_inner);
        match found.error {
            Some(e) => Err(e),
            None => Ok(found.state()),
        }
    }

    /// The route of card `card`, ready to drive with the card's first type
    /// and the plan's options. `None` without such a card.
    pub fn route(&self, card: u32) -> Option<Arc<PlannedRoute>> {
        // Copied outside the lock: a route can be long.
        let cards = lock(&self.found).cards.clone();
        let card = cards.get(card as usize)?;
        Some(Arc::new(PlannedRoute {
            route: card.route.clone(),
            trip: Trip {
                destination: self.to,
                route_type: *card.types.first()?,
                options: self.options,
            },
            pack: self.pack.clone(),
        }))
    }

    /// Stops the search; a waiting [`Self::wait_change`] fails with
    /// `Superseded`. The cards found stay.
    pub fn cancel(&self) {
        self.end(NavError::Superseded);
        if let Some(workers) = self.workers.upgrade() {
            workers.cancel_choices(self.id);
            // The last handle when the navigator closed meanwhile: its drop
            // waits for the routing threads, the caller must not.
            if let Some(last) = Arc::into_inner(workers) {
                drop(drop_elsewhere(last));
            }
        }
    }
}

impl Drop for RoutePlan {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::Navigator;
    use crate::nav::tests::{
        JAUDE, NORTH_OF_JAUDE, OUTSIDE, STATION, bounded, fix_at, nav, spin_until,
    };
    use crate::nav::{GeoPoint, TripStatus};
    use crate::pack::PackHandle;
    use brumie_host::{Gate, JobResult, WorkerOptions};
    use std::sync::atomic::Ordering::SeqCst;
    use std::sync::mpsc;
    use std::time::Duration;

    /// Every state of `plan` until it is done.
    fn states(plan: &Arc<RoutePlan>) -> Result<Vec<PlanState>, NavError> {
        let plan = plan.clone();
        bounded(move || {
            let mut seen = Vec::new();
            loop {
                let last = seen.last().map_or(0, |s: &PlanState| s.version);
                let state = plan.wait_change(last)?;
                let done = state.done;
                seen.push(state);
                if done {
                    return Ok(seen);
                }
            }
        })
    }

    /// A navigator whose urgent thread takes no job until the gate opens.
    fn gated() -> (Arc<Navigator>, Arc<Gate>) {
        let gate = Gate::closed();
        let options = WorkerOptions {
            urgent_gate: Some(gate.clone()),
            ..WorkerOptions::default()
        };
        let n = Navigator::with_options(PackHandle::test_fixture(), options);
        (n, gate)
    }

    /// The result of `wait_change(0)` on a thread of its own, which waits
    /// when this returns: what the test does next must wake it.
    fn waiter(plan: &Arc<RoutePlan>) -> mpsc::Receiver<Result<PlanState, NavError>> {
        let (tx, rx) = mpsc::channel();
        let before = plan.waits.load(SeqCst);
        let waiting = plan.clone();
        std::thread::spawn(move || {
            let _ = tx.send(waiting.wait_change(0));
        });
        // Counted under the plan's lock, which only the wait gives back.
        spin_until(|| plan.waits.load(SeqCst) > before);
        rx
    }

    fn answer(rx: &mpsc::Receiver<Result<PlanState, NavError>>) -> Result<PlanState, NavError> {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("ends within 10 s")
    }

    #[test]
    fn plan_fills_up() {
        let n = nav();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let seen = states(&plan).expect("routes");
        assert!(seen[0].version > 0);
        assert!(seen.windows(2).all(|w| w[0].version < w[1].version));
        let last = seen.last().unwrap();
        assert!((1..=4).contains(&last.cards.len()));
        assert_eq!(last.cards[0].kinds[0], RouteKind::Fastest);
        assert_eq!(last.cards[0].fuel_saved_l, 0.0);
        let mut kinds: Vec<RouteKind> = last.cards.iter().flat_map(|c| c.kinds.clone()).collect();
        kinds.sort_by_key(|k| *k as u8);
        let all = [
            RouteKind::Fastest,
            RouteKind::Eco,
            RouteKind::Shortest,
            RouteKind::Simplest,
        ];
        assert_eq!(kinds, all);
        for (i, card) in (0..).zip(&last.cards) {
            let route = plan.route(i).expect("the card's route");
            assert_eq!(route.length_m(), card.length_m);
            assert_eq!(route.duration_s(), card.duration_s);
            assert_eq!(RouteKind::from(route.trip.route_type), card.kinds[0]);
            assert!(card.fuel_saved_l >= 0.0);
        }
        assert!(plan.route(last.cards.len() as u32).is_none());
        // Nothing more will come: no wait.
        let again = bounded({
            let (plan, version) = (plan.clone(), last.version);
            move || plan.wait_change(version)
        });
        assert_eq!(again.as_ref(), Ok(last));
        n.close();
    }

    #[test]
    fn plan_uses_the_latest_fix_or_fails() {
        let n = nav();
        assert_eq!(
            n.plan_routes(None, STATION).err(),
            Some(NavError::NoPosition)
        );
        n.on_fix(fix_at(JAUDE, 0.0));
        let plan = n.plan_routes(None, STATION).expect("a plan");
        assert!(states(&plan).is_ok());
        n.close();
        assert_eq!(
            n.plan_routes(Some(JAUDE), STATION).err(),
            Some(NavError::Closed)
        );
        let n = Navigator::new(PackHandle::tiles_only_fixture());
        assert_eq!(
            n.plan_routes(Some(JAUDE), STATION).err(),
            Some(NavError::NoRouting)
        );
        n.close();
    }

    /// A pack whose roads are O - A, three ways from A to B, and B - D: a
    /// motorway, a slower toll road and a plain road, slower still. With it,
    /// O and D. The fixture itself has neither motorways nor tolls.
    fn three_ways() -> (Arc<PackHandle>, GeoPoint, GeoPoint) {
        use brumie_core::pack::SectionKind;
        use brumie_core::routing::{BuildEdge, BuildNode, GraphBuilder, RoadClass};
        let at = |east: f64, north: f64| LonLat {
            lon: JAUDE.lon + east,
            lat: JAUDE.lat + north,
        };
        let mut g = GraphBuilder::new();
        for east in [0.0, 0.01, 0.05, 0.06] {
            g.nodes.push(BuildNode {
                pos: at(east, 0.0),
                traffic_signals: false,
            });
        }
        let mut road = |from, to, class, speed, north, toll| {
            let mut e = BuildEdge::new(from, to, class);
            e.speed_kmh = [speed; 2];
            e.shape = vec![at(0.005 + 0.025 * from as f64, north)];
            e.toll = toll;
            g.edges.push(e);
        };
        road(0, 1, RoadClass::Residential, 50, 0.0, false);
        road(1, 2, RoadClass::Motorway, 130, 0.001, false);
        road(1, 2, RoadClass::Primary, 90, 0.004, true);
        road(1, 2, RoadClass::Primary, 50, -0.008, false);
        road(2, 3, RoadClass::Residential, 50, 0.0, false);
        let section = g.build().expect("builds");
        let pack = PackHandle::resigned_fixture(
            &[SectionKind::MapTiles, SectionKind::Routing],
            |kind, data| {
                if kind == SectionKind::Routing {
                    *data = section.clone();
                }
            },
        );
        (pack, at(0.002, 0.0).into(), at(0.058, 0.0).into())
    }

    #[test]
    fn plan_respects_options() {
        let (pack, from, to) = three_ways();
        let n = Navigator::new(pack);
        // (tolls, highways) allowed: what the Fastest route then uses.
        for (tolls_allowed, highways_allowed) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let options = TripOptions {
                tolls_allowed,
                highways_allowed,
            };
            n.set_options(options);
            let plan = n.plan_routes(Some(from), to).expect("a plan");
            // For the next plans only.
            n.set_options(RouteOptions::ALLOW_ALL.into());
            let seen = states(&plan).expect("routes");
            let cards = &seen.last().unwrap().cards;
            for i in 0..cards.len() {
                let route = plan.route(i as u32).expect("a route");
                assert_eq!(TripOptions::from(route.trip.options), options);
                assert!(highways_allowed || !route.route.uses_motorway);
                assert!(tolls_allowed || !route.uses_tolls());
            }
            let fastest = plan.route(0).expect("a route");
            assert_eq!(fastest.route.uses_motorway, highways_allowed);
            assert_eq!(fastest.uses_tolls(), tolls_allowed && !highways_allowed);
        }
        n.close();
    }

    #[test]
    fn plan_to_the_same_spot_arrives() {
        // At Jaude the nearest road is a dead end, which other trips do not
        // start on.
        for spot in [STATION, JAUDE] {
            let n = nav();
            let plan = n.plan_routes(Some(spot), spot).expect("a plan");
            let seen = states(&plan).expect("routes");
            assert!(seen.last().unwrap().cards[0].duration_s < 60.0);
            n.start_trip(plan.route(0).expect("a route"), false)
                .expect("starts");
            n.on_fix(fix_at(spot, 0.0));
            assert_eq!(n.snapshot().expect("a trip").status, TripStatus::Arrived);
            n.close();
        }
    }

    #[test]
    fn plan_without_any_route_is_an_error() {
        let n = nav();
        let plan = n.plan_routes(Some(JAUDE), OUTSIDE).expect("a plan");
        assert_eq!(states(&plan).err(), Some(NavError::NoRoadNearDestination));
        // It stays one.
        assert_eq!(states(&plan).err(), Some(NavError::NoRoadNearDestination));
        assert!(plan.route(0).is_none());
        n.close();
    }

    #[test]
    fn newer_plan_supersedes_the_last() {
        let (n, gate) = gated();
        let old = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let waiting = waiter(&old);
        let new = n.plan_routes(Some(STATION), JAUDE).expect("a plan");
        assert_eq!(answer(&waiting), Err(NavError::Superseded));
        gate.open();
        assert!(states(&new).is_ok());
        assert_eq!(old.wait_change(0), Err(NavError::Superseded));
        n.close();
    }

    #[test]
    fn cancel_ends_a_waiting_plan() {
        let (n, gate) = gated();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let waiting = waiter(&plan);
        plan.cancel();
        assert_eq!(answer(&waiting), Err(NavError::Superseded));
        // The next plan is not affected.
        gate.open();
        let next = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        plan.cancel();
        drop(plan);
        assert!(states(&next).is_ok());
        n.close();
    }

    /// No route is searched for a plan nobody holds any more.
    #[test]
    fn dropped_plan_cancels_its_job() {
        let (n, gate) = gated();
        n.hold_notify(true);
        drop(n.plan_routes(Some(JAUDE), STATION).expect("a plan"));
        gate.open();
        // The first answer of the routing thread, which waits in `notify`.
        spin_until(|| n.notify_held() > 0);
        let result = n.next_result().expect("an answer");
        assert!(matches!(result, JobResult::Superseded { .. }), "{result:?}");
        n.hold_notify(false);
        n.close();
    }

    #[test]
    fn a_new_card_wakes_a_waiting_plan() {
        let (n, gate) = gated();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let waiting = waiter(&plan);
        gate.open();
        // The next card may be there before the woken thread reads them.
        assert!(!answer(&waiting).expect("a card").cards.is_empty());
        n.close();
    }

    /// Making cards takes long on long routes: neither the navigator's lock
    /// nor the plan's, which the render thread takes, may be held for it.
    #[test]
    fn cards_are_made_without_a_lock_the_map_takes() {
        let (n, gate) = gated();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let folding = lock(&plan.folding);
        gate.open();
        spin_until(|| !lock(&plan.inbox).is_empty());
        // The routing thread is about to fold, or waits to.
        bounded({
            let (n, plan) = (n.clone(), plan.clone());
            move || {
                n.on_fix(fix_at(JAUDE, 0.0));
                assert!(n.position().is_some());
                assert_eq!(plan.view().bounds(), None);
                assert!(plan.route(0).is_none());
            }
        });
        drop(folding);
        states(&plan).expect("routes");
        assert!(plan.view().bounds().is_some());
        n.close();
    }

    #[test]
    fn the_map_view_changes_only_with_a_new_card() {
        let n = nav();
        let route = bounded({
            let n = n.clone();
            move || n.plan_fastest(Some(JAUDE), STATION)
        })
        .expect("a route");
        let to = STATION.into();
        let plan = RoutePlan::new(1, to, RouteOptions::ALLOW_ALL, Weak::new(), Weak::new());
        let none = plan.view();
        plan.push(RouteType::Fastest, route.route.clone());
        assert!(Arc::ptr_eq(&plan.view(), &none), "not folded yet");
        plan.fold();
        let one = plan.view();
        assert!(!Arc::ptr_eq(&one, &none));
        // The same route: a type more on the card.
        plan.push(RouteType::Eco, route.route.clone());
        plan.finish(None);
        plan.fold();
        assert!(Arc::ptr_eq(&plan.view(), &one));
        let state = plan.wait_change(0).expect("a state");
        assert!(state.done && state.version == 3);
        assert_eq!(state.cards.len(), 1);
        assert_eq!(state.cards[0].kinds, [RouteKind::Fastest, RouteKind::Eco]);
        // Nothing is added to an ended plan.
        plan.end(NavError::Closed);
        plan.push(RouteType::Shortest, route.route.clone());
        plan.finish(None);
        plan.fold();
        assert_eq!(plan.wait_change(0), Err(NavError::Closed));
        n.close();
    }

    #[test]
    fn close_ends_a_waiting_plan() {
        let (n, _gate) = gated();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let waiting = waiter(&plan);
        n.close();
        assert_eq!(answer(&waiting), Err(NavError::Closed));
        // Kotlin may drop the navigator without `shutdown`.
        let (n, _gate) = gated();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        let waiting = waiter(&plan);
        drop(n);
        assert_eq!(answer(&waiting), Err(NavError::Closed));
        plan.cancel();
    }

    #[test]
    fn start_after_moving_reroutes() {
        let n = nav();
        let plan = n.plan_routes(Some(JAUDE), STATION).expect("a plan");
        states(&plan).expect("routes");
        n.start_trip(plan.route(0).expect("a route"), false)
            .expect("starts");
        // Moved on while choosing: 300 m north of the start, heading west.
        for _ in 0..10 {
            n.advance_clock_ms(1000);
            n.on_fix(fix_at(NORTH_OF_JAUDE, 270.0));
        }
        spin_until(|| n.snapshot().expect("a trip").generation > 0);
        n.close();
    }
}
