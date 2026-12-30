// SPDX-License-Identifier: GPL-3.0-or-later
//! Two routing threads: urgent and background.
//!
//! * **Urgent** (`brumie-route-urgent`): on-demand reroutes, then route
//!   choices or a single route. A queued reroute goes ahead of the others;
//!   a newer reroute replaces a queued one, and a newer `Choices` or `Route`
//!   replaces a queued one of either (answered `Superseded`).
//!   A `Choices` job sends each [`JobResult::Choice`] as soon as it is
//!   found. After every route type it looks whether it was cancelled
//!   ([`RoutingWorkers::cancel_choices`]) or a newer `Choices` or `Route`
//!   waits, and then stops. Its one final answer is `ChoicesDone` or
//!   `Superseded`.
//! * **Background** (`brumie-route-bg`): a queue with the toll alternative
//!   at the front (a newer one replaces a queued one) and junction jobs
//!   (wrong exits) at the back (a newer one of the same generation replaces
//!   a queued one). It searches with a lower label cap.
//!
//! Each thread owns an `Arc` of the pack, the routing section opened from
//! its memory map and its own [`SearchScratch`]; it blocks on a `Condvar`
//! while it has nothing to do. Navigation jobs carry the generation of the
//! route they were asked for. Only the generation set by
//! [`RoutingWorkers::set_generation`] is current: queued jobs of any other
//! are dropped before they start, and the results of jobs that finish
//! after the generation changed are not sent. A search is never cancelled
//! once started (a `Choices` job stops between its searches).
//!
//! After every job the thread shrinks its scratch to
//! [`WorkerOptions::keep_labels`], sends the results (`Choice`s are sent
//! during the job) and calls `notify` once per result. A job that panics is reported as `Err(RouteError::NoRoute)`,
//! so the thread keeps running and every started job of the current
//! generation is answered (a junction job: once per wrong exit it routed).
//! `notify` runs only on routing threads, never with the state lock held
//! (it may call `try_recv`, and one call may find several results), and dropping the last `Arc<RoutingWorkers>` inside it, on a
//! routing thread, does not join that thread.
//! Nothing here logs: positions never leave the job and its result.
use brumie_core::geo::LonLat;
use brumie_core::nav::{Trip, wrong_exits};
use brumie_core::routing::{
    Graph, GraphId, MAX_LABELS, Route, RouteError, RouteOptions, RouteRequest, RouteType,
    RoutingSection, SearchScratch, reroute, route, route_choices_with, route_from_edge,
};
use std::collections::VecDeque;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::LoadedPack;

/// Label cap of the background thread's searches.
pub const BACKGROUND_MAX_LABELS: usize = 1 << 18;
/// Labels a thread's scratch keeps between jobs.
pub const SCRATCH_KEEP_LABELS: usize = 1 << 16;

/// Search limits of the two threads.
#[derive(Clone, Debug)]
pub struct WorkerOptions {
    pub urgent_max_labels: usize,
    pub background_max_labels: usize,
    /// Labels each scratch keeps after a job (memory above it is released).
    pub keep_labels: usize,
    /// Test only: the urgent thread waits on it before taking each job.
    #[cfg(any(test, feature = "test-gate"))]
    pub urgent_gate: Option<Arc<Gate>>,
    /// Test only: the background thread waits on it before taking each job.
    #[cfg(any(test, feature = "test-gate"))]
    pub bg_gate: Option<Arc<Gate>>,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            urgent_max_labels: MAX_LABELS,
            background_max_labels: BACKGROUND_MAX_LABELS,
            keep_labels: SCRATCH_KEEP_LABELS,
            #[cfg(any(test, feature = "test-gate"))]
            urgent_gate: None,
            #[cfg(any(test, feature = "test-gate"))]
            bg_gate: None,
        }
    }
}

/// Test only (feature `test-gate`, so other crates' tests can use it):
/// holds a thread before its next job until opened.
#[cfg(any(test, feature = "test-gate"))]
#[derive(Debug, Default)]
pub struct Gate {
    closed: Mutex<bool>,
    cv: Condvar,
}

#[cfg(any(test, feature = "test-gate"))]
impl Gate {
    /// A gate that holds its thread.
    #[must_use]
    pub fn closed() -> Arc<Self> {
        Arc::new(Self {
            closed: Mutex::new(true),
            cv: Condvar::new(),
        })
    }

    /// Lets the thread (and every later job) through.
    pub fn open(&self) {
        *lock(&self.closed) = false;
        self.cv.notify_all();
    }

    fn pass(&self) {
        let guard = lock(&self.closed);
        drop(
            self.cv
                .wait_while(guard, |closed| *closed)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

/// A routing job. `Choices` goes to the urgent thread; the others are
/// navigation jobs of route `generation`, numbered `seq` by their session.
#[derive(Clone)]
pub enum Job {
    /// The route choices from `from` to `to` (urgent). A newer one
    /// replaces a queued older one and stops a running older one.
    Choices {
        id: u64,
        from: LonLat,
        to: LonLat,
        options: RouteOptions,
    },
    /// One route of `route_type` from `from` to `to` (urgent). Shares the
    /// slot of `Choices`: a newer `Route` or `Choices` replaces a queued
    /// one, which is answered with [`JobResult::Superseded`]. Once the
    /// workers are dropped, queued jobs are never answered and results may
    /// not be delivered: the owner releases its own waiters.
    Route {
        id: u64,
        from: LonLat,
        to: LonLat,
        route_type: RouteType,
        options: RouteOptions,
    },
    /// Route again to the trip's destination (urgent, ahead of `Choices`).
    Reroute {
        generation: u32,
        seq: u32,
        from: LonLat,
        bearing_deg: Option<f32>,
        trip: Trip,
    },
    /// The trip with the toll toggle flipped, `trip.options` already
    /// flipped (background, front of the queue).
    TollAlternative {
        generation: u32,
        seq: u32,
        from: LonLat,
        bearing_deg: Option<f32>,
        trip: Trip,
    },
    /// Route from each wrong exit of `route`'s maneuver `maneuver`
    /// (background, back of the queue).
    Junction {
        generation: u32,
        seq: u32,
        route: Arc<Route>,
        maneuver: u32,
        trip: Trip,
    },
}

impl Job {
    /// The generation of a navigation job; `None` for `Choices` and `Route`.
    fn generation(&self) -> Option<u32> {
        match self {
            Job::Choices { .. } | Job::Route { .. } => None,
            Job::Reroute { generation, .. }
            | Job::TollAlternative { generation, .. }
            | Job::Junction { generation, .. } => Some(*generation),
        }
    }
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden = format_args!("<hidden>");
        match self {
            Job::Choices { id, options, .. } => f
                .debug_struct("Choices")
                .field("id", id)
                .field("from", &hidden)
                .field("to", &hidden)
                .field("options", options)
                .finish(),
            Job::Route {
                id,
                route_type,
                options,
                ..
            } => f
                .debug_struct("Route")
                .field("id", id)
                .field("from", &hidden)
                .field("to", &hidden)
                .field("route_type", route_type)
                .field("options", options)
                .finish(),
            Job::Reroute {
                generation,
                seq,
                bearing_deg,
                trip,
                ..
            }
            | Job::TollAlternative {
                generation,
                seq,
                bearing_deg,
                trip,
                ..
            } => {
                let name = if matches!(self, Job::Reroute { .. }) {
                    "Reroute"
                } else {
                    "TollAlternative"
                };
                f.debug_struct(name)
                    .field("generation", generation)
                    .field("seq", seq)
                    .field("from", &hidden)
                    .field("bearing_deg", bearing_deg)
                    .field("trip", trip)
                    .finish()
            }
            Job::Junction {
                generation,
                seq,
                maneuver,
                trip,
                ..
            } => f
                .debug_struct("Junction")
                .field("generation", generation)
                .field("seq", seq)
                .field("route", &hidden)
                .field("maneuver", maneuver)
                .field("trip", trip)
                .finish(),
        }
    }
}

/// What a job gave. A `Junction` job gives one `Ready` per wrong exit.
#[derive(Clone)]
pub enum JobResult {
    /// One route type of a [`Job::Choices`], sent as soon as it is found;
    /// `search_ms` counts from the start of the job. Fold them with
    /// [`add_choice`](brumie_core::routing::add_choice).
    Choice {
        id: u64,
        route_type: RouteType,
        route: Route,
        search_ms: u32,
    },
    /// The last answer to a [`Job::Choices`]. `error` only when no type
    /// found a route.
    ChoicesDone { id: u64, error: Option<RouteError> },
    /// The answer to a [`Job::Route`].
    Route {
        id: u64,
        result: Result<Route, RouteError>,
        search_ms: u32,
    },
    /// The `Route` or `Choices` job `id` will not be answered otherwise: it
    /// was replaced before it started, or it is a `Choices` job that was
    /// cancelled or stopped for a newer one (some of its `Choice`s may have
    /// been sent). A replaced one is queued without a `notify` of its own;
    /// the routing thread's next `notify` follows. After the workers are
    /// dropped nothing is answered any more.
    Superseded { id: u64 },
    Reroute {
        generation: u32,
        seq: u32,
        result: Result<Route, RouteError>,
        search_ms: u32,
    },
    TollAlternative {
        generation: u32,
        seq: u32,
        result: Result<Route, RouteError>,
    },
    Ready {
        generation: u32,
        seq: u32,
        maneuver: u32,
        exit: GraphId,
        result: Result<Route, RouteError>,
    },
}

/// Prints a route result without the route (it holds positions).
struct HiddenRoute<'a>(&'a Result<Route, RouteError>);

impl fmt::Debug for HiddenRoute<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Ok(_) => f.write_str("Ok(<hidden>)"),
            Err(e) => write!(f, "Err({e:?})"),
        }
    }
}

impl fmt::Debug for JobResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobResult::Choice {
                id,
                route_type,
                search_ms,
                ..
            } => f
                .debug_struct("Choice")
                .field("id", id)
                .field("route_type", route_type)
                .field("route", &format_args!("<hidden>"))
                .field("search_ms", search_ms)
                .finish(),
            JobResult::ChoicesDone { id, error } => f
                .debug_struct("ChoicesDone")
                .field("id", id)
                .field("error", error)
                .finish(),
            JobResult::Route {
                id,
                result,
                search_ms,
            } => f
                .debug_struct("Route")
                .field("id", id)
                .field("result", &HiddenRoute(result))
                .field("search_ms", search_ms)
                .finish(),
            JobResult::Superseded { id } => f.debug_struct("Superseded").field("id", id).finish(),
            JobResult::Reroute {
                generation,
                seq,
                result,
                search_ms,
            } => f
                .debug_struct("Reroute")
                .field("generation", generation)
                .field("seq", seq)
                .field("result", &HiddenRoute(result))
                .field("search_ms", search_ms)
                .finish(),
            JobResult::TollAlternative {
                generation,
                seq,
                result,
            } => f
                .debug_struct("TollAlternative")
                .field("generation", generation)
                .field("seq", seq)
                .field("result", &HiddenRoute(result))
                .finish(),
            // The exit is an edge of the public pack: a position.
            JobResult::Ready {
                generation,
                seq,
                maneuver,
                result,
                ..
            } => f
                .debug_struct("Ready")
                .field("generation", generation)
                .field("seq", seq)
                .field("maneuver", maneuver)
                .field("exit", &format_args!("<hidden>"))
                .field("result", &HiddenRoute(result))
                .finish(),
        }
    }
}

/// What the host and both threads share, under one lock.
struct State {
    shutdown: bool,
    generation: u32,
    /// Urgent: the queued reroute, then the queued choices.
    reroute: Option<Job>,
    /// The queued `Choices` or `Route` job (one slot); true once a queued
    /// `Choices` job was cancelled.
    choices: Option<(Job, bool)>,
    /// The `Choices` job the urgent thread is running: its id, and true
    /// once cancelled.
    running: Option<(u64, bool)>,
    background: VecDeque<Job>,
    results: VecDeque<JobResult>,
}

impl State {
    fn current(&self, job: &Job) -> bool {
        job.generation().is_none_or(|g| g == self.generation)
    }

    /// The next urgent job of the current generation, if any, and whether
    /// it was cancelled. A `Choices` job is the running one from here on.
    fn take_urgent(&mut self) -> Option<(Job, bool)> {
        if let Some(job) = self.reroute.take()
            && self.current(&job)
        {
            return Some((job, false));
        }
        let taken = self.choices.take();
        if let Some((Job::Choices { id, .. }, cancelled)) = &taken {
            self.running = Some((*id, *cancelled));
        }
        taken
    }

    /// True when the running `Choices` job is to stop: cancelled, a newer
    /// `Choices` or `Route` waits, or the workers are shutting down.
    fn choices_stopped(&self) -> bool {
        self.shutdown || self.choices.is_some() || matches!(self.running, Some((_, true)))
    }

    /// The next background job of the current generation, if any; stale
    /// ones met on the way are dropped.
    fn take_background(&mut self) -> Option<Job> {
        while let Some(job) = self.background.pop_front() {
            if self.current(&job) {
                return Some(job);
            }
        }
        None
    }

    fn has_work(&self, urgent: bool) -> bool {
        if urgent {
            self.reroute.is_some() || self.choices.is_some()
        } else {
            !self.background.is_empty()
        }
    }
}

struct Shared {
    state: Mutex<State>,
    /// Wakes the urgent thread (new urgent job or shutdown).
    urgent_cv: Condvar,
    /// Wakes the background thread (new background job or shutdown).
    bg_cv: Condvar,
    urgent_capacity: AtomicUsize,
    bg_capacity: AtomicUsize,
    notify: Arc<dyn Fn() + Send + Sync>,
    /// Test only: jobs the background thread started.
    #[cfg(test)]
    bg_started: AtomicUsize,
}

impl Shared {
    /// Calls the host's callback; it must not stop the caller. Only
    /// routing threads call it, never with `state` locked (it may call
    /// `try_recv`).
    fn notify_one(&self) {
        let _ = catch_unwind(AssertUnwindSafe(|| (self.notify)()));
    }
}

/// Locks `m`, carrying on after a panic elsewhere (the state stays valid:
/// no job runs while the lock is held).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The urgent and background routing threads.
pub struct RoutingWorkers {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    #[cfg(any(test, feature = "test-gate"))]
    gates: Vec<Arc<Gate>>,
}

impl RoutingWorkers {
    /// Starts both threads with [`WorkerOptions::default`]. `notify` is
    /// called (on a routing thread) once per result sent.
    ///
    /// # Panics
    ///
    /// When the OS cannot start a thread.
    pub fn spawn(pack: Arc<LoadedPack>, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::spawn_with(pack, notify, WorkerOptions::default())
    }

    /// Starts both threads with `options`. See [`Self::spawn`].
    pub fn spawn_with(
        pack: Arc<LoadedPack>,
        notify: Arc<dyn Fn() + Send + Sync>,
        options: WorkerOptions,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                shutdown: false,
                generation: 0,
                reroute: None,
                choices: None,
                running: None,
                background: VecDeque::new(),
                results: VecDeque::new(),
            }),
            urgent_cv: Condvar::new(),
            bg_cv: Condvar::new(),
            urgent_capacity: AtomicUsize::new(0),
            bg_capacity: AtomicUsize::new(0),
            notify,
            #[cfg(test)]
            bg_started: AtomicUsize::new(0),
        });
        let mut workers = Self {
            shared: Arc::clone(&shared),
            threads: Vec::with_capacity(2),
            #[cfg(any(test, feature = "test-gate"))]
            gates: [options.urgent_gate.clone(), options.bg_gate.clone()]
                .into_iter()
                .flatten()
                .collect(),
        };
        for urgent in [true, false] {
            let worker = Worker {
                shared: Arc::clone(&shared),
                pack: Arc::clone(&pack),
                urgent,
                max_labels: if urgent {
                    options.urgent_max_labels
                } else {
                    options.background_max_labels
                },
                keep_labels: options.keep_labels,
                #[cfg(any(test, feature = "test-gate"))]
                gate: if urgent {
                    options.urgent_gate.clone()
                } else {
                    options.bg_gate.clone()
                },
            };
            let name = if urgent {
                "brumie-route-urgent"
            } else {
                "brumie-route-bg"
            };
            // On failure, unwinding drops `workers`, which stops the
            // thread already started.
            let handle = thread::Builder::new()
                .name(name.into())
                .spawn(move || worker.run())
                .expect("cannot start a routing thread");
            workers.threads.push(handle);
        }
        workers
    }

    /// Queues `job` on its thread (see the module docs) and wakes it.
    pub fn submit(&self, job: Job) {
        let mut s = lock(&self.shared.state);
        let urgent = match job {
            Job::Choices { .. } | Job::Route { .. } => {
                if let Some((Job::Choices { id, .. } | Job::Route { id, .. }, _)) =
                    s.choices.replace((job, false))
                {
                    // Delivered by a routing thread's next `notify`: a slot
                    // is only occupied while a worker is busy, woken or
                    // gated, and it notifies for every result it sends.
                    s.results.push_back(JobResult::Superseded { id });
                }
                true
            }
            Job::Reroute { .. } => {
                s.reroute = Some(job);
                true
            }
            Job::TollAlternative { .. } => {
                s.background
                    .retain(|j| !matches!(j, Job::TollAlternative { .. }));
                s.background.push_front(job);
                false
            }
            Job::Junction { generation, .. } => {
                s.background.retain(
                    |j| !matches!(j, Job::Junction { generation: g, .. } if *g == generation),
                );
                s.background.push_back(job);
                false
            }
        };
        drop(s);
        if urgent {
            self.shared.urgent_cv.notify_one();
        } else {
            self.shared.bg_cv.notify_one();
        }
    }

    /// Cancels the [`Job::Choices`] `id`, queued or running: the routing
    /// thread answers it with [`JobResult::Superseded`] and no further
    /// [`JobResult::Choice`] of it is sent (those already sent stay). A
    /// running search finishes first. Nothing happens when the job was
    /// already answered, or for another kind of job.
    pub fn cancel_choices(&self, id: u64) {
        let mut s = lock(&self.shared.state);
        if let Some((Job::Choices { id: queued, .. }, cancelled)) = &mut s.choices
            && *queued == id
        {
            *cancelled = true;
        } else if let Some((running, cancelled)) = &mut s.running
            && *running == id
        {
            *cancelled = true;
        }
    }

    /// Makes `generation` the only current one: queued navigation jobs of
    /// any other are dropped now, and results of running ones are not sent.
    pub fn set_generation(&self, generation: u32) {
        let mut s = lock(&self.shared.state);
        s.generation = generation;
        if s.reroute.as_ref().is_some_and(|j| !s.current(j)) {
            s.reroute = None;
        }
        let State {
            background,
            generation,
            ..
        } = &mut *s;
        background.retain(|j| j.generation().is_none_or(|g| g == *generation));
    }

    /// The current generation (see [`Self::set_generation`]).
    pub(crate) fn generation(&self) -> u32 {
        lock(&self.shared.state).generation
    }

    /// Test only: jobs the background thread started.
    #[cfg(test)]
    pub(crate) fn bg_started(&self) -> usize {
        self.shared.bg_started.load(Ordering::SeqCst)
    }

    /// The oldest result not taken yet.
    pub fn try_recv(&self) -> Option<JobResult> {
        lock(&self.shared.state).results.pop_front()
    }

    /// Labels each thread's scratch holds after its last job: (urgent,
    /// background).
    pub fn scratch_label_capacities(&self) -> (usize, usize) {
        (
            self.shared.urgent_capacity.load(Ordering::Acquire),
            self.shared.bg_capacity.load(Ordering::Acquire),
        )
    }
}

impl Drop for RoutingWorkers {
    /// Stops both threads: a running search finishes (a `Choices` job starts
    /// no further one), queued jobs are
    /// dropped without an answer (not even `Superseded`) and results may
    /// stay undelivered: the owner must release anyone waiting. Returns once both have exited, except the current thread
    /// (the last `Arc` dropped inside `notify`): it only gets the shutdown
    /// flag and ends when it returns to its loop.
    fn drop(&mut self) {
        lock(&self.shared.state).shutdown = true;
        self.shared.urgent_cv.notify_all();
        self.shared.bg_cv.notify_all();
        #[cfg(any(test, feature = "test-gate"))]
        for g in &self.gates {
            g.open();
        }
        let me = thread::current().id();
        for t in self.threads.drain(..) {
            if t.thread().id() == me {
                continue;
            }
            // A thread only ends by returning: jobs' panics are caught.
            let _ = t.join();
        }
    }
}

/// One routing thread.
struct Worker {
    shared: Arc<Shared>,
    pack: Arc<LoadedPack>,
    urgent: bool,
    max_labels: usize,
    keep_labels: usize,
    #[cfg(any(test, feature = "test-gate"))]
    gate: Option<Arc<Gate>>,
}

impl Worker {
    fn run(self) {
        let section = self.pack.routing();
        let mut scratch = SearchScratch::with_cap(self.max_labels);
        let cv = if self.urgent {
            &self.shared.urgent_cv
        } else {
            &self.shared.bg_cv
        };
        loop {
            {
                let s = lock(&self.shared.state);
                let s = cv
                    .wait_while(s, |s| !s.shutdown && !s.has_work(self.urgent))
                    .unwrap_or_else(PoisonError::into_inner);
                if s.shutdown {
                    return;
                }
            }
            #[cfg(any(test, feature = "test-gate"))]
            if let Some(g) = &self.gate {
                g.pass();
            }
            let job = {
                let mut s = lock(&self.shared.state);
                if s.shutdown {
                    return;
                }
                if self.urgent {
                    s.take_urgent()
                } else {
                    s.take_background().map(|job| (job, false))
                }
            };
            let Some((job, cancelled)) = job else {
                continue;
            };
            #[cfg(test)]
            if !self.urgent {
                self.shared.bg_started.fetch_add(1, Ordering::SeqCst);
            }
            let results = match job {
                Job::Choices { id, .. } if cancelled => vec![JobResult::Superseded { id }],
                job => self.run_job(section.as_ref(), &mut scratch, job),
            };
            scratch.shrink_to(self.keep_labels);
            let capacity = if self.urgent {
                &self.shared.urgent_capacity
            } else {
                &self.shared.bg_capacity
            };
            capacity.store(scratch.label_capacity(), Ordering::Release);
            let sent = {
                let mut s = lock(&self.shared.state);
                let mut sent = 0;
                for mut r in results {
                    // Decided with the push, so a cancel or a newer job
                    // before it always wins.
                    if let JobResult::ChoicesDone { id, .. } = r
                        && s.choices_stopped()
                    {
                        r = JobResult::Superseded { id };
                    }
                    if result_generation(&r).is_none_or(|g| g == s.generation) {
                        s.results.push_back(r);
                        sent += 1;
                    }
                }
                if self.urgent {
                    s.running = None;
                }
                sent
            };
            for _ in 0..sent {
                // The lock is released: `notify` may call `try_recv`.
                self.shared.notify_one();
            }
        }
    }

    /// Sends `choice` during its job, unless the job is to stop; false when
    /// it is.
    fn send_choice(&self, choice: Option<JobResult>) -> bool {
        {
            let mut s = lock(&self.shared.state);
            if s.choices_stopped() {
                return false;
            }
            let Some(choice) = choice else {
                return true;
            };
            s.results.push_back(choice);
        }
        self.shared.notify_one();
        !lock(&self.shared.state).choices_stopped()
    }

    /// Runs `job`; a panic gives `Err(RouteError::NoRoute)`.
    fn run_job(
        &self,
        section: Option<&RoutingSection<'_>>,
        scratch: &mut SearchScratch,
        job: Job,
    ) -> Vec<JobResult> {
        let started = Instant::now();
        let ms = || u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        // A panic may leave the scratch half used: it is cleared after the
        // job (`shrink_to`).
        let mut guarded = |f: &mut dyn FnMut(&RoutingSection<'_>, &mut SearchScratch)| {
            catch_unwind(AssertUnwindSafe(|| {
                section.map(|sec| f(sec, scratch)).is_some()
            }))
        };
        match job {
            Job::Choices {
                id,
                from,
                to,
                options,
            } => {
                let mut found = false;
                let mut first_err = None;
                let mut ends = Ok(());
                let _ = guarded(&mut |sec, sc| {
                    ends = route_choices_with(sec, from, to, options, sc, &mut |t, r| {
                        let choice = match r {
                            Ok(route) => {
                                found = true;
                                Some(JobResult::Choice {
                                    id,
                                    route_type: t,
                                    route,
                                    search_ms: ms(),
                                })
                            }
                            Err(e) => {
                                first_err.get_or_insert(e);
                                None
                            }
                        };
                        self.send_choice(choice)
                    });
                });
                // Without a route: the ends' error, else the first type's.
                let error =
                    (!found).then(|| ends.err().or(first_err).unwrap_or(RouteError::NoRoute));
                vec![JobResult::ChoicesDone { id, error }]
            }
            Job::Route {
                id,
                from,
                to,
                route_type,
                options,
            } => {
                let mut result = Err(RouteError::NoRoute);
                let _ = guarded(&mut |sec, sc| {
                    let req = RouteRequest {
                        origin: from,
                        destination: to,
                        route_type,
                        options,
                    };
                    result = route(sec, &req, sc);
                });
                vec![JobResult::Route {
                    id,
                    result,
                    search_ms: ms(),
                }]
            }
            Job::Reroute {
                generation,
                seq,
                from,
                bearing_deg,
                trip,
            } => {
                let mut result = Err(RouteError::NoRoute);
                let _ = guarded(&mut |sec, sc| {
                    result = reroute_trip(sec, from, bearing_deg, &trip, sc);
                });
                vec![JobResult::Reroute {
                    generation,
                    seq,
                    result,
                    search_ms: ms(),
                }]
            }
            Job::TollAlternative {
                generation,
                seq,
                from,
                bearing_deg,
                trip,
            } => {
                let mut result = Err(RouteError::NoRoute);
                let _ = guarded(&mut |sec, sc| {
                    result = reroute_trip(sec, from, bearing_deg, &trip, sc);
                });
                vec![JobResult::TollAlternative {
                    generation,
                    seq,
                    result,
                }]
            }
            Job::Junction {
                generation,
                seq,
                route,
                maneuver,
                trip,
            } => {
                let mut exits = Vec::new();
                let _ = guarded(&mut |sec, _| {
                    exits = wrong_exits(&mut Graph::new(sec), &route, maneuver);
                });
                let mut out = Vec::with_capacity(exits.len());
                for exit in exits {
                    // No search for a route that is no longer driven.
                    if lock(&self.shared.state).generation != generation {
                        break;
                    }
                    let mut result = Err(RouteError::NoRoute);
                    let _ = guarded(&mut |sec, sc| {
                        result = route_from_edge(
                            sec,
                            exit,
                            trip.destination,
                            trip.route_type,
                            trip.options,
                            sc,
                        );
                    });
                    out.push(JobResult::Ready {
                        generation,
                        seq,
                        maneuver,
                        exit,
                        result,
                    });
                }
                out
            }
        }
    }
}

/// The trip's route from `from`, heading `bearing_deg`.
fn reroute_trip(
    sec: &RoutingSection<'_>,
    from: LonLat,
    bearing_deg: Option<f32>,
    trip: &Trip,
    scratch: &mut SearchScratch,
) -> Result<Route, RouteError> {
    reroute(
        sec,
        from,
        bearing_deg,
        trip.destination,
        trip.route_type,
        trip.options,
        scratch,
    )
}

/// The generation of a navigation result; `None` for the others.
fn result_generation(r: &JobResult) -> Option<u32> {
    match r {
        JobResult::Choice { .. }
        | JobResult::ChoicesDone { .. }
        | JobResult::Route { .. }
        | JobResult::Superseded { .. } => None,
        JobResult::Reroute { generation, .. }
        | JobResult::TollAlternative { generation, .. }
        | JobResult::Ready { generation, .. } => Some(*generation),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{LoadedPack, load_pack, read_public_key};
    use brumie_core::geo::LonLat;
    use brumie_core::nav::{Trip, is_decision, wrong_exits};
    use brumie_core::routing::{
        Graph, GraphId, Route, RouteError, RouteOptions, RouteRequest, RouteType, SearchScratch,
        route,
    };
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    pub(crate) const JAUDE: LonLat = LonLat {
        lon: 3.0822,
        lat: 45.7772,
    };
    pub(crate) const STATION: LonLat = LonLat {
        lon: 3.1003,
        lat: 45.7787,
    };
    const WAIT: Duration = Duration::from_secs(10);

    pub(crate) fn fixture() -> Arc<LoadedPack> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let key = read_public_key(&dir.join("dev.pub")).unwrap();
        Arc::new(load_pack(&dir.join("clermont.brumiepack"), &[(0, key)]).expect("loads"))
    }

    pub(crate) fn trip() -> Trip {
        Trip {
            destination: STATION,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        }
    }

    /// JAUDE → STATION, Fastest, every road allowed.
    pub(crate) fn jaude_route(pack: &LoadedPack) -> Route {
        let section = pack.routing().expect("fixture has routing");
        let req = RouteRequest {
            origin: JAUDE,
            destination: STATION,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        };
        route(&section, &req, &mut SearchScratch::new()).expect("a route")
    }

    /// The route's first decision maneuver and its wrong exits.
    pub(crate) fn first_junction(pack: &LoadedPack, r: &Route) -> (u32, Vec<GraphId>) {
        let section = pack.routing().expect("fixture has routing");
        let mut g = Graph::new(&section);
        let m = r
            .maneuvers
            .iter()
            .position(|m| is_decision(m.kind))
            .expect("a decision maneuver");
        let m = u32::try_from(m).unwrap();
        let exits = wrong_exits(&mut g, r, m);
        assert!(!exits.is_empty(), "maneuver {m} has no wrong exit");
        (m, exits)
    }

    /// Counts `notify` calls and wakes the waiting test.
    #[derive(Default)]
    pub(crate) struct Notified {
        count: Mutex<usize>,
        cv: Condvar,
    }

    impl Notified {
        pub(crate) fn count(&self) -> usize {
            *self.count.lock().unwrap()
        }
    }

    pub(crate) fn spawn_counted(options: WorkerOptions) -> (RoutingWorkers, Arc<Notified>) {
        let n = Arc::new(Notified::default());
        let n2 = Arc::clone(&n);
        let notify = Arc::new(move || {
            *n2.count.lock().unwrap() += 1;
            n2.cv.notify_all();
        });
        (RoutingWorkers::spawn_with(fixture(), notify, options), n)
    }

    /// The next result, waiting at most 10 s (woken by `notify`).
    pub(crate) fn next(w: &RoutingWorkers, n: &Notified) -> JobResult {
        let deadline = Instant::now() + WAIT;
        let mut guard = n.count.lock().unwrap();
        loop {
            if let Some(r) = w.try_recv() {
                return r;
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .expect("no result within 10 s");
            guard = n.cv.wait_timeout(guard, left).unwrap().0;
        }
    }

    /// Waits (at most 10 s) until `notify` was called `count` times.
    fn wait_count(n: &Notified, count: usize) {
        let guard = n.count.lock().unwrap();
        let (guard, timeout) =
            n.cv.wait_timeout_while(guard, WAIT, |c| *c < count)
                .unwrap();
        assert!(!timeout.timed_out(), "{} notifies within 10 s", *guard);
    }

    fn choices(id: u64) -> Job {
        Job::Choices {
            id,
            from: JAUDE,
            to: STATION,
            options: RouteOptions::ALLOW_ALL,
        }
    }

    fn route_job(id: u64) -> Job {
        Job::Route {
            id,
            from: JAUDE,
            to: STATION,
            route_type: RouteType::Fastest,
            options: RouteOptions::ALLOW_ALL,
        }
    }

    fn reroute_job(generation: u32, seq: u32) -> Job {
        Job::Reroute {
            generation,
            seq,
            from: JAUDE,
            bearing_deg: None,
            trip: trip(),
        }
    }

    fn toll_job(generation: u32, seq: u32) -> Job {
        Job::TollAlternative {
            generation,
            seq,
            from: JAUDE,
            bearing_deg: None,
            trip: trip(),
        }
    }

    fn junction_job(generation: u32, seq: u32, r: &Arc<Route>, maneuver: u32) -> Job {
        Job::Junction {
            generation,
            seq,
            route: Arc::clone(r),
            maneuver,
            trip: trip(),
        }
    }

    fn kind(r: &JobResult) -> &'static str {
        match r {
            JobResult::Choice { .. } => "Choice",
            JobResult::ChoicesDone { .. } => "ChoicesDone",
            JobResult::Reroute { .. } => "Reroute",
            JobResult::TollAlternative { .. } => "TollAlternative",
            JobResult::Ready { .. } => "Ready",
            JobResult::Route { .. } => "Route",
            JobResult::Superseded { .. } => "Superseded",
        }
    }

    /// A worker pool whose first `notify` reports on the returned receiver
    /// and then holds the routing thread until the sender is used (or
    /// dropped), at most 10 s.
    fn spawn_held(options: WorkerOptions) -> (RoutingWorkers, Arc<Notified>, Hold) {
        let n = Arc::new(Notified::default());
        let n2 = Arc::clone(&n);
        let (held_tx, held) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let gate = Mutex::new(Some((held_tx, release_rx)));
        let notify = Arc::new(move || {
            *n2.count.lock().unwrap() += 1;
            n2.cv.notify_all();
            let first = lock(&gate).take();
            if let Some((held, release)) = first {
                let _ = held.send(());
                let _ = release.recv_timeout(WAIT);
            }
        });
        let w = RoutingWorkers::spawn_with(fixture(), notify, options);
        (w, n, Hold { held, release })
    }

    struct Hold {
        held: mpsc::Receiver<()>,
        release: mpsc::Sender<()>,
    }

    impl Hold {
        fn wait(&self) {
            self.held
                .recv_timeout(WAIT)
                .expect("a first notify in 10 s");
        }

        fn release(&self) {
            self.release.send(()).expect("the routing thread waits");
        }
    }

    /// The results of choices job `id` up to its final answer: the types
    /// found, and that answer.
    fn choices_of(w: &RoutingWorkers, n: &Notified, id: u64) -> (Vec<RouteType>, JobResult) {
        let mut types = Vec::new();
        loop {
            match next(w, n) {
                JobResult::Choice {
                    id: got,
                    route_type,
                    route,
                    ..
                } => {
                    assert_eq!(got, id);
                    assert_eq!(route.route_type, route_type);
                    types.push(route_type);
                }
                last @ (JobResult::ChoicesDone { .. } | JobResult::Superseded { .. }) => {
                    return (types, last);
                }
                other => panic!("unexpected {}", kind(&other)),
            }
        }
    }

    /// Answers a route job queued now, so every earlier urgent job was
    /// answered in full, and checks that nothing else waits.
    fn nothing_more(w: &RoutingWorkers, n: &Notified) {
        w.submit(route_job(99));
        let res = next(w, n);
        assert!(
            matches!(res, JobResult::Route { id: 99, .. }),
            "unexpected {}",
            kind(&res)
        );
        assert!(w.try_recv().is_none());
    }

    #[test]
    fn choices_come_one_by_one() {
        let (w, n, hold) = spawn_held(WorkerOptions::default());
        w.submit(choices(7));
        hold.wait();
        // The routing thread is still in the job: one choice, no end yet.
        let first = w.try_recv().expect("a first choice");
        assert!(matches!(
            first,
            JobResult::Choice {
                id: 7,
                route_type: RouteType::Fastest,
                ..
            }
        ));
        assert!(w.try_recv().is_none());
        hold.release();
        let (types, last) = choices_of(&w, &n, 7);
        assert_eq!(types, RouteType::ALL[1..]);
        assert!(matches!(
            last,
            JobResult::ChoicesDone { id: 7, error: None }
        ));
        nothing_more(&w, &n);
    }

    #[test]
    fn newer_choices_stop_a_running_one() {
        for newer in [choices(2), route_job(2)] {
            let is_choices = matches!(newer, Job::Choices { .. });
            let (w, n, hold) = spawn_held(WorkerOptions::default());
            w.submit(choices(1));
            hold.wait();
            assert!(matches!(
                w.try_recv(),
                Some(JobResult::Choice { id: 1, .. })
            ));
            w.submit(newer);
            hold.release();
            let (types, last) = choices_of(&w, &n, 1);
            assert_eq!(types, [], "no further choice of the old job");
            assert!(matches!(last, JobResult::Superseded { id: 1 }));
            if is_choices {
                let (types, last) = choices_of(&w, &n, 2);
                assert_eq!(types, RouteType::ALL);
                assert!(matches!(
                    last,
                    JobResult::ChoicesDone { id: 2, error: None }
                ));
            } else {
                assert!(matches!(next(&w, &n), JobResult::Route { id: 2, .. }));
            }
            nothing_more(&w, &n);
        }
    }

    #[test]
    fn cancelled_choices_answer_superseded() {
        // Queued: nothing is searched, and the answer still comes with a
        // `notify`.
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            urgent_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        w.submit(choices(1));
        w.cancel_choices(1);
        w.cancel_choices(1);
        assert!(w.try_recv().is_none(), "answered by the routing thread");
        gate.open();
        wait_count(&n, 1);
        assert!(matches!(
            w.try_recv(),
            Some(JobResult::Superseded { id: 1 })
        ));
        nothing_more(&w, &n);

        // Running.
        let (w, n, hold) = spawn_held(WorkerOptions::default());
        w.submit(choices(2));
        hold.wait();
        assert!(matches!(
            w.try_recv(),
            Some(JobResult::Choice { id: 2, .. })
        ));
        w.cancel_choices(2);
        hold.release();
        let (types, last) = choices_of(&w, &n, 2);
        assert_eq!(types, []);
        assert!(matches!(last, JobResult::Superseded { id: 2 }));
        nothing_more(&w, &n);
    }

    #[test]
    fn cancel_of_another_id_or_a_route_does_nothing() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            urgent_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        w.submit(route_job(1));
        w.cancel_choices(1);
        gate.open();
        assert!(matches!(next(&w, &n), JobResult::Route { id: 1, .. }));
        w.submit(choices(2));
        w.cancel_choices(3);
        let (types, last) = choices_of(&w, &n, 2);
        assert_eq!(types, RouteType::ALL);
        assert!(matches!(
            last,
            JobResult::ChoicesDone { id: 2, error: None }
        ));
        // Too late: the job was answered.
        w.cancel_choices(2);
        nothing_more(&w, &n);
    }

    #[test]
    fn replaced_cancelled_choices_are_answered_once() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            urgent_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        w.submit(choices(1));
        w.cancel_choices(1);
        w.submit(choices(2));
        gate.open();
        assert!(matches!(next(&w, &n), JobResult::Superseded { id: 1 }));
        // The cancel was for job 1 alone.
        let (types, last) = choices_of(&w, &n, 2);
        assert_eq!(types, RouteType::ALL);
        assert!(matches!(
            last,
            JobResult::ChoicesDone { id: 2, error: None }
        ));
        nothing_more(&w, &n);
    }

    #[test]
    fn drop_stops_running_choices() {
        let (w, _n, hold) = spawn_held(WorkerOptions::default());
        w.submit(choices(1));
        hold.wait();
        let shared = Arc::clone(&w.shared);
        let (done_tx, done) = mpsc::channel();
        let dropper = thread::spawn(move || {
            drop(w);
            let _ = done_tx.send(());
        });
        // The shutdown flag is up before the held thread goes on.
        let deadline = Instant::now() + WAIT;
        while !lock(&shared.state).shutdown {
            assert!(Instant::now() < deadline, "no shutdown within 10 s");
            thread::yield_now();
        }
        hold.release();
        done.recv_timeout(WAIT).expect("dropped within 10 s");
        dropper.join().unwrap();
        let results: Vec<JobResult> = lock(&shared.state).results.drain(..).collect();
        let kinds: Vec<&str> = results.iter().map(kind).collect();
        assert_eq!(kinds, ["Choice", "Superseded"]);
    }

    #[test]
    fn choices_without_a_road_say_why() {
        let (w, n) = spawn_counted(WorkerOptions::default());
        w.submit(Job::Choices {
            id: 1,
            from: JAUDE,
            // Well outside the fixture's roads.
            to: LonLat {
                lon: 2.0,
                lat: 45.0,
            },
            options: RouteOptions::ALLOW_ALL,
        });
        let (types, last) = choices_of(&w, &n, 1);
        assert_eq!(types, []);
        assert!(matches!(
            last,
            JobResult::ChoicesDone {
                id: 1,
                error: Some(RouteError::NoRoadNearDestination)
            }
        ));
        nothing_more(&w, &n);
    }

    #[test]
    fn scratch_shrinks_after_choices() {
        let (w, n) = spawn_counted(WorkerOptions::default());
        w.submit(choices(1));
        let (_, last) = choices_of(&w, &n, 1);
        assert!(matches!(last, JobResult::ChoicesDone { id: 1, .. }));
        assert!(w.scratch_label_capacities().0 <= SCRATCH_KEEP_LABELS);
    }

    #[test]
    fn choices_come_back_with_their_id() {
        let (w, n) = spawn_counted(WorkerOptions::default());
        w.submit(choices(7));
        let (types, last) = choices_of(&w, &n, 7);
        assert_eq!(types, RouteType::ALL);
        assert!(matches!(
            last,
            JobResult::ChoicesDone { id: 7, error: None }
        ));
    }

    #[test]
    fn newer_choices_replace_a_queued_one() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            urgent_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        w.submit(choices(1));
        w.submit(choices(2));
        gate.open();
        // The replaced one is answered at once, so a waiter never hangs.
        assert!(matches!(next(&w, &n), JobResult::Superseded { id: 1 }));
        let (_, last) = choices_of(&w, &n, 2);
        assert!(matches!(last, JobResult::ChoicesDone { id: 2, .. }));
        w.submit(choices(3));
        let (_, last) = choices_of(&w, &n, 3);
        assert!(matches!(last, JobResult::ChoicesDone { id: 3, .. }));
        assert!(w.try_recv().is_none());
    }

    #[test]
    fn urgent_reroute_not_blocked_by_background() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            bg_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        let pack = fixture();
        let r = Arc::new(jaude_route(&pack));
        let (m, _) = first_junction(&pack, &r);
        w.submit(junction_job(0, 0, &r, m));
        w.submit(reroute_job(0, 1));
        match next(&w, &n) {
            JobResult::Reroute {
                generation,
                seq,
                result,
                ..
            } => {
                assert_eq!((generation, seq), (0, 1));
                assert!(result.is_ok(), "reroute failed: {:?}", result.err());
            }
            other => panic!("expected Reroute, got {}", kind(&other)),
        }
        gate.open();
    }

    #[test]
    fn stale_jobs_never_start() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            bg_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        let pack = fixture();
        let r = Arc::new(jaude_route(&pack));
        let (m, _) = first_junction(&pack, &r);
        w.set_generation(1);
        w.submit(junction_job(1, 0, &r, m));
        w.set_generation(2);
        w.submit(toll_job(2, 1));
        gate.open();
        let mut seen = Vec::new();
        loop {
            let res = next(&w, &n);
            let done = matches!(res, JobResult::TollAlternative { generation: 2, .. });
            seen.push(res);
            if done {
                break;
            }
        }
        // A gen-2 junction queued behind: a gen-1 one still queued would
        // answer first.
        w.submit(junction_job(2, 2, &r, m));
        loop {
            let res = next(&w, &n);
            let done = matches!(res, JobResult::Ready { generation: 2, .. });
            seen.push(res);
            if done {
                break;
            }
        }
        for res in &seen {
            if let JobResult::Ready { generation, .. } = res {
                assert_eq!(*generation, 2, "a stale junction was routed");
            }
        }
        // The toll alternative and the gen-2 junction only.
        assert_eq!(w.shared.bg_started.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn background_cap_applies() {
        let (w, n) = spawn_counted(WorkerOptions {
            background_max_labels: 64,
            ..WorkerOptions::default()
        });
        w.submit(toll_job(0, 0));
        match next(&w, &n) {
            JobResult::TollAlternative { result, .. } => {
                assert_eq!(result.err(), Some(RouteError::SearchLimit));
            }
            other => panic!("expected TollAlternative, got {}", kind(&other)),
        }
        w.submit(reroute_job(0, 1));
        match next(&w, &n) {
            JobResult::Reroute { result, .. } => {
                assert!(result.is_ok(), "reroute failed: {:?}", result.err());
            }
            other => panic!("expected Reroute, got {}", kind(&other)),
        }
    }

    #[test]
    fn scratch_shrinks_after_big_search() {
        let (w, n) = spawn_counted(WorkerOptions {
            keep_labels: 1024,
            ..WorkerOptions::default()
        });
        w.submit(choices(1));
        let (_, last) = choices_of(&w, &n, 1);
        assert!(matches!(last, JobResult::ChoicesDone { id: 1, .. }));
        let (urgent, _) = w.scratch_label_capacities();
        assert!(urgent <= 1024, "urgent keeps {urgent} labels");
    }

    #[test]
    fn notify_called_per_result() {
        let (w, n) = spawn_counted(WorkerOptions::default());
        w.submit(choices(1));
        w.submit(reroute_job(0, 0));
        w.submit(toll_job(0, 1));
        // Four choices and their end, the reroute, the toll alternative.
        wait_count(&n, 7);
        let mut received = 0;
        while w.try_recv().is_some() {
            received += 1;
        }
        assert_eq!(received, 7);
        assert_eq!(n.count(), received);
    }

    #[test]
    fn debug_hides_positions_and_exits() {
        let r = Arc::new(jaude_route(&fixture()));
        // Distinctive numbers: neither may show up in the text.
        let exit = GraphId {
            level: 2,
            tile: 123_457,
            index: 98_761,
        };
        let jobs = [
            choices(1),
            reroute_job(0, 1),
            toll_job(0, 2),
            junction_job(0, 3, &r, 1),
        ];
        let results = [
            JobResult::Choice {
                id: 1,
                route_type: RouteType::Fastest,
                route: (*r).clone(),
                search_ms: 4,
            },
            JobResult::Reroute {
                generation: 0,
                seq: 1,
                result: Ok((*r).clone()),
                search_ms: 4,
            },
            JobResult::TollAlternative {
                generation: 0,
                seq: 2,
                result: Ok((*r).clone()),
            },
            JobResult::Ready {
                generation: 0,
                seq: 3,
                maneuver: 1,
                exit,
                result: Ok((*r).clone()),
            },
        ];
        let mut texts: Vec<String> = jobs.iter().map(|j| format!("{j:?}")).collect();
        texts.extend(results.iter().map(|j| format!("{j:?}")));
        let positions = [JAUDE, STATION, r.shape[0], r.shape[r.shape.len() / 2]];
        for text in &texts {
            assert!(text.contains("hidden"), "nothing hidden");
            for p in positions {
                let leaked =
                    text.contains(&format!("{}", p.lon)) || text.contains(&format!("{}", p.lat));
                assert!(!leaked, "a position leaked");
            }
            assert!(
                !text.contains("123457") && !text.contains("98761"),
                "the exit leaked"
            );
        }
    }

    #[test]
    fn drop_joins_threads() {
        let (w, _n) = spawn_counted(WorkerOptions::default());
        let pack = fixture();
        let r = Arc::new(jaude_route(&pack));
        let (m, _) = first_junction(&pack, &r);
        w.submit(choices(1));
        w.submit(reroute_job(0, 0));
        w.submit(toll_job(0, 1));
        w.submit(junction_job(0, 2, &r, m));
        let t = Instant::now();
        drop(w);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    #[test]
    fn route_job_gives_one_route() {
        let (w, n) = spawn_counted(WorkerOptions::default());
        w.submit(route_job(5));
        match next(&w, &n) {
            JobResult::Route { id, result, .. } => {
                assert_eq!(id, 5);
                let r = result.expect("a route");
                assert_eq!(r.route_type, RouteType::Fastest);
                assert!(r.shape.len() > 1);
            }
            other => panic!("expected Route, got {}", kind(&other)),
        }
        assert!(w.try_recv().is_none());
    }

    #[test]
    fn newer_plan_supersedes_queued_plan() {
        let gate = Gate::closed();
        let (w, n) = spawn_counted(WorkerOptions {
            urgent_gate: Some(Arc::clone(&gate)),
            ..WorkerOptions::default()
        });
        w.submit(route_job(1));
        w.submit(route_job(2));
        // A Choices job shares the slot: it replaces the queued Route too.
        w.submit(choices(3));
        w.submit(route_job(4));
        gate.open();
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(match next(&w, &n) {
                JobResult::Superseded { id } => ("Superseded", id),
                JobResult::Route { id, result, .. } => {
                    assert!(result.is_ok());
                    ("Route", id)
                }
                other => panic!("unexpected {}", kind(&other)),
            });
        }
        assert_eq!(
            got,
            [
                ("Superseded", 1),
                ("Superseded", 2),
                ("Superseded", 3),
                ("Route", 4)
            ]
        );
        assert!(w.try_recv().is_none());
    }

    /// Runs `scenario` on a thread; a deadlock fails the test after 10 s
    /// instead of hanging it.
    fn within_10s(scenario: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            scenario();
            let _ = tx.send(());
        });
        rx.recv_timeout(WAIT)
            .expect("the scenario finished in 10 s");
    }

    #[test]
    fn notify_may_take_results() {
        within_10s(|| {
            let cell: Arc<OnceLock<Weak<RoutingWorkers>>> = Arc::new(OnceLock::new());
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let c2 = Arc::clone(&cell);
            // Like the phone's navigator: take every result from `notify`.
            let notify = Arc::new(move || {
                if let Some(w) = c2.get().and_then(Weak::upgrade) {
                    while let Some(r) = w.try_recv() {
                        let _ = lock(&tx).send(r);
                    }
                }
            });
            let w = Arc::new(RoutingWorkers::spawn(fixture(), notify));
            cell.set(Arc::downgrade(&w)).unwrap();
            w.submit(route_job(1));
            match rx.recv_timeout(WAIT).expect("a result in 10 s") {
                JobResult::Route { id: 1, result, .. } => assert!(result.is_ok()),
                other => panic!("expected Route, got {}", kind(&other)),
            }
        });
    }

    #[test]
    fn drop_from_notify_does_not_join_itself() {
        within_10s(|| {
            let slot: Arc<Mutex<Option<Arc<RoutingWorkers>>>> = Arc::new(Mutex::new(None));
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let s2 = Arc::clone(&slot);
            // The last strong reference is dropped on the routing thread.
            let notify = Arc::new(move || {
                let taken = lock(&s2).take();
                if taken.is_some() {
                    drop(taken);
                    let _ = lock(&tx).send(());
                }
            });
            let w = Arc::new(RoutingWorkers::spawn(fixture(), notify));
            // The slot holds the only strong reference before the job runs.
            *lock(&slot) = Some(Arc::clone(&w));
            let w = Arc::downgrade(&w);
            w.upgrade().expect("alive").submit(route_job(1));
            // A panic while dropping would skip the send above.
            rx.recv_timeout(WAIT).expect("dropped inside notify");
        });
    }

    #[test]
    fn submit_never_notifies_on_the_callers_thread() {
        let me = thread::current().id();
        let ids: Arc<Mutex<Vec<thread::ThreadId>>> = Arc::new(Mutex::new(Vec::new()));
        let i2 = Arc::clone(&ids);
        let n = Arc::new(Notified::default());
        let n2 = Arc::clone(&n);
        let notify = Arc::new(move || {
            lock(&i2).push(thread::current().id());
            *n2.count.lock().unwrap() += 1;
            n2.cv.notify_all();
        });
        let gate = Gate::closed();
        let w = RoutingWorkers::spawn_with(
            fixture(),
            notify,
            WorkerOptions {
                urgent_gate: Some(Arc::clone(&gate)),
                ..WorkerOptions::default()
            },
        );
        w.submit(route_job(1));
        w.submit(route_job(2));
        w.submit(choices(3));
        assert_eq!(n.count(), 0, "submit notified");
        gate.open();
        for id in [1, 2] {
            assert!(matches!(next(&w, &n), JobResult::Superseded { id: got } if got == id));
        }
        let (_, last) = choices_of(&w, &n, 3);
        assert!(matches!(last, JobResult::ChoicesDone { id: 3, .. }));
        let ids = lock(&ids);
        assert!(!ids.is_empty());
        assert!(ids.iter().all(|t| *t != me), "notify ran on the caller");
    }

    #[test]
    fn route_debug_hides_positions() {
        let r = jaude_route(&fixture());
        let job = format!("{:?}", route_job(9));
        let res = format!(
            "{:?}",
            JobResult::Route {
                id: 9,
                result: Ok(r.clone()),
                search_ms: 3,
            }
        );
        let sup = format!("{:?}", JobResult::Superseded { id: 9 });
        assert!(sup.contains("Superseded"));
        for text in [job, res] {
            assert!(text.contains("hidden"), "nothing hidden");
            for p in [JAUDE, STATION, r.shape[0], r.shape[r.shape.len() / 2]] {
                assert!(!text.contains(&format!("{}", p.lon)), "a position leaked");
                assert!(!text.contains(&format!("{}", p.lat)), "a position leaked");
            }
        }
    }
}
