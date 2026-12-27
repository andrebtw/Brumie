// SPDX-License-Identifier: GPL-3.0-or-later
//! Tiles prepared (decoded, tessellated, label candidates extracted) on a
//! worker thread, so the render thread only uploads finished meshes.
//!
//! One worker blocks on a [`Condvar`] while it has nothing to do: it never
//! polls. The queue of wanted tiles is replaced as a whole whenever the camera
//! moves, so a fast fling never leaves the worker busy with tiles that left the
//! screen. At most [`PREP_RESULTS_CAP`] finished meshes wait for the render
//! thread (plus the one the worker is blocked on), so memory stays bounded.

use crate::TileSource;
use crate::cache::CacheKey;
use crate::tessellate::{TileMesh, tessellate_tile};
use brumie_core::geo::TileId;
use brumie_core::labels::{self, LabelCandidate};
use brumie_core::mvt;
use brumie_core::style::Style;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// Finished meshes that may wait to be uploaded. The worker blocks (without
/// polling) once this many are waiting.
pub const PREP_RESULTS_CAP: usize = 8;

/// One tile to prepare.
#[derive(Clone)]
pub struct PrepJob {
    pub key: CacheKey,
    pub style: Arc<Style>,
    /// Display pixel ratio of the camera that wanted the tile.
    pub pixel_ratio: f32,
}

/// A prepared tile. `mesh` is `None` when there is nothing to draw (missing
/// or undecodable tile, or no matching features); `labels` are the tile's
/// label candidates (at most `MAX_TILE_CANDIDATES`), kept even without a
/// mesh.
pub struct PreparedTile {
    pub key: CacheKey,
    pub mesh: Option<TileMesh>,
    pub labels: Vec<LabelCandidate>,
}

/// What [`build_tile`] made of one tile.
pub(crate) struct BuiltTile {
    pub mesh: Option<TileMesh>,
    pub labels: Vec<LabelCandidate>,
}

/// Decodes one tile, tessellates it and extracts its label candidates.
/// A missing or undecodable tile gives no mesh and no labels.
pub(crate) fn build_tile(
    source: &dyn TileSource,
    id: TileId,
    style: &Style,
    style_zoom: u8,
    pixel_ratio: f32,
) -> BuiltTile {
    let decoded = source.tile(id).and_then(|b| mvt::decode(&b).ok());
    let Some(tile) = decoded else {
        return BuiltTile {
            mesh: None,
            labels: Vec::new(),
        };
    };
    let mesh = tessellate_tile(&tile, style, style_zoom, id.z, pixel_ratio);
    BuiltTile {
        mesh: (!mesh.indices.is_empty()).then_some(mesh),
        labels: labels::extract(&tile, id),
    }
}

#[derive(Default)]
struct State {
    queue: VecDeque<PrepJob>,
    /// The key being prepared.
    current: Option<CacheKey>,
    /// Keys finished (or being sent) and not received yet.
    unreceived: Vec<CacheKey>,
    stop: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A worker thread that prepares wanted tiles.
pub struct TilePrep {
    shared: Arc<Shared>,
    results: Mutex<Option<Receiver<PreparedTile>>>,
    zoom_range: (u8, u8),
    worker: Option<JoinHandle<()>>,
}

impl TilePrep {
    /// Starts the worker. `notify` is called after each result is ready (from
    /// the worker thread): it must be cheap and must not block.
    pub fn spawn(
        source: Arc<dyn TileSource + Send + Sync>,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> TilePrep {
        let zoom_range = source.zoom_range();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let (tx, rx) = sync_channel(PREP_RESULTS_CAP);
        let worker = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("brumie-tile-prep".into())
                .spawn(move || worker_loop(&shared, &*source, &tx, &*notify))
                .ok()
        };
        TilePrep {
            shared,
            results: Mutex::new(Some(rx)),
            zoom_range,
            worker,
        }
    }

    /// Replaces the queue with `jobs` (nearest first). Keys that are being
    /// prepared or wait in the results are skipped.
    pub fn want(&self, jobs: Vec<PrepJob>) {
        let mut s = self.shared.lock();
        let State {
            queue,
            current,
            unreceived,
            ..
        } = &mut *s;
        queue.clear();
        queue.extend(
            jobs.into_iter()
                .filter(|j| *current != Some(j.key) && !unreceived.contains(&j.key)),
        );
        drop(s);
        self.shared.wake.notify_one();
    }

    /// `(min_zoom, max_zoom)` of the source's tiles.
    pub fn zoom_range(&self) -> (u8, u8) {
        self.zoom_range
    }

    /// The next finished tile, without waiting.
    pub fn try_recv(&self) -> Option<PreparedTile> {
        let tile = {
            let guard = self.results.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref()?.try_recv().ok()?
        };
        let mut s = self.shared.lock();
        if let Some(i) = s.unreceived.iter().position(|k| *k == tile.key) {
            s.unreceived.swap_remove(i);
        }
        Some(tile)
    }

    /// Jobs queued, being prepared, or finished and not received yet.
    pub fn in_flight(&self) -> usize {
        let s = self.shared.lock();
        s.queue.len() + usize::from(s.current.is_some()) + s.unreceived.len()
    }

    /// True when a finished tile waits to be received.
    pub(crate) fn has_results(&self) -> bool {
        !self.shared.lock().unreceived.is_empty()
    }
}

impl Drop for TilePrep {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_one();
        // A worker blocked on a full channel wakes up when the receiver goes.
        drop(
            self.results
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        );
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn worker_loop(
    shared: &Shared,
    source: &dyn TileSource,
    tx: &SyncSender<PreparedTile>,
    notify: &(dyn Fn() + Send + Sync),
) {
    loop {
        let job = {
            let mut s = shared.lock();
            loop {
                if s.stop {
                    return;
                }
                if let Some(job) = s.queue.pop_front() {
                    s.current = Some(job.key);
                    break job;
                }
                s = shared.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        let key = job.key;
        let built = catch_unwind(AssertUnwindSafe(|| {
            build_tile(
                source,
                key.tile,
                &job.style,
                key.style_zoom,
                job.pixel_ratio,
            )
        }));
        let mut s = shared.lock();
        s.current = None;
        // A panic outside the per-feature guard costs this tile only: it
        // counts as "nothing to draw", so it is never asked for again.
        let BuiltTile { mesh, labels } = built.unwrap_or(BuiltTile {
            mesh: None,
            labels: Vec::new(),
        });
        if s.stop {
            return;
        }
        s.unreceived.push(key);
        drop(s);
        if tx.send(PreparedTile { key, mesh, labels }).is_err() {
            return;
        }
        notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(10);

    /// Counts calls; the first call can block until released.
    struct Stub {
        calls: Mutex<Vec<TileId>>,
        block_first: AtomicBool,
        entered: Mutex<Sender<()>>,
        release: Mutex<Receiver<()>>,
    }

    struct StubControl {
        entered: Receiver<()>,
        release: Sender<()>,
    }

    fn stub(block_first: bool) -> (Arc<Stub>, StubControl) {
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel();
        let s = Arc::new(Stub {
            calls: Mutex::new(Vec::new()),
            block_first: AtomicBool::new(block_first),
            entered: Mutex::new(entered_tx),
            release: Mutex::new(release_rx),
        });
        (
            s,
            StubControl {
                entered: entered_rx,
                release: release_tx,
            },
        )
    }

    impl Stub {
        fn call_count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    impl TileSource for Stub {
        fn tile(&self, id: TileId) -> Option<Vec<u8>> {
            self.calls.lock().unwrap().push(id);
            if self.block_first.swap(false, Ordering::SeqCst) {
                self.entered.lock().unwrap().send(()).unwrap();
                let _ = self.release.lock().unwrap().recv_timeout(WAIT);
            }
            None
        }
        fn zoom_range(&self) -> (u8, u8) {
            (0, 14)
        }
    }

    fn key(x: u32) -> CacheKey {
        CacheKey {
            tile: TileId { z: 14, x, y: 0 },
            generation: 0,
            style_zoom: 14,
        }
    }

    fn jobs(xs: &[u32]) -> Vec<PrepJob> {
        let style = Arc::new(Style::day());
        xs.iter()
            .map(|&x| PrepJob {
                key: key(x),
                style: Arc::clone(&style),
                pixel_ratio: 1.0,
            })
            .collect()
    }

    fn counting_notify() -> (Arc<dyn Fn() + Send + Sync>, Receiver<()>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        (
            Arc::new(move || {
                let _ = tx.lock().unwrap().send(());
            }),
            rx,
        )
    }

    fn recv_blocking(prep: &TilePrep, notified: &Receiver<()>) -> PreparedTile {
        loop {
            if let Some(t) = prep.try_recv() {
                return t;
            }
            notified.recv_timeout(WAIT).expect("no result in time");
        }
    }

    #[test]
    fn prepares_wanted_tiles_and_notifies() {
        let (s, _c) = stub(false);
        let (notify, notified) = counting_notify();
        let prep = TilePrep::spawn(s.clone(), notify);
        prep.want(jobs(&[1, 2, 3]));
        for _ in 0..3 {
            notified.recv_timeout(WAIT).expect("notified");
        }
        assert!(prep.has_results());
        let got: Vec<_> = (0..3).map(|_| prep.try_recv().unwrap().key).collect();
        assert_eq!(got, vec![key(1), key(2), key(3)]);
        assert!(prep.try_recv().is_none());
        assert_eq!(prep.in_flight(), 0);
        assert!(
            notified.try_recv().is_err(),
            "exactly one notify per result"
        );
    }

    #[test]
    fn want_replaces_the_queue() {
        let (s, c) = stub(true);
        let (notify, notified) = counting_notify();
        let prep = TilePrep::spawn(s.clone(), notify);
        prep.want(jobs(&[1]));
        c.entered.recv_timeout(WAIT).expect("worker on A");
        prep.want(jobs(&[2, 3]));
        prep.want(jobs(&[4]));
        // The key being prepared is skipped when wanted again.
        prep.want(jobs(&[1, 4]));
        assert_eq!(prep.in_flight(), 2, "A running, D queued");
        c.release.send(()).unwrap();
        let first = recv_blocking(&prep, &notified).key;
        let second = recv_blocking(&prep, &notified).key;
        assert_eq!((first, second), (key(1), key(4)));
        assert_eq!(s.call_count(), 2);
    }

    #[test]
    fn results_are_bounded() {
        let (s, _c) = stub(false);
        let (notify, _n) = counting_notify();
        let prep = TilePrep::spawn(s.clone(), notify);
        let xs: Vec<u32> = (0..50).collect();
        prep.want(jobs(&xs));
        let start = Instant::now();
        while s.call_count() < PREP_RESULTS_CAP + 1 {
            assert!(start.elapsed() < WAIT, "worker never filled the channel");
            std::thread::yield_now();
        }
        // Give a runaway worker the chance to show itself.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(prep.in_flight(), 50);
        assert!(s.call_count() <= PREP_RESULTS_CAP + 1, "{}", s.call_count());
    }

    #[test]
    fn missing_tile_gives_none() {
        let (s, _c) = stub(false);
        let (notify, notified) = counting_notify();
        let prep = TilePrep::spawn(s, notify);
        prep.want(jobs(&[7]));
        let t = recv_blocking(&prep, &notified);
        assert_eq!(t.key, key(7));
        assert!(t.mesh.is_none());
    }

    /// One z14 tile with a named street and nothing to draw.
    struct OneStreet;

    impl TileSource for OneStreet {
        fn tile(&self, _id: TileId) -> Option<Vec<u8>> {
            use brumie_core::mvt::{Feature, GeomType, Geometry, Layer, Tile, Value};
            let layer = Layer {
                name: "transportation_name".into(),
                extent: 4096,
                keys: vec!["class".into(), "name".into()],
                values: vec![
                    Value::String("secondary".into()),
                    Value::String("Rue Blatin".into()),
                ],
                features: vec![Feature {
                    id: None,
                    kind: GeomType::LineString,
                    tags: vec![0, 0, 1, 1],
                    geometry: mvt::encode_geometry(&Geometry::Lines(vec![vec![
                        [100, 2048],
                        [4000, 2048],
                    ]])),
                }],
            };
            Some(mvt::encode(&Tile {
                layers: vec![layer],
            }))
        }
        fn zoom_range(&self) -> (u8, u8) {
            (0, 14)
        }
    }

    #[test]
    fn worker_results_carry_labels() {
        let (notify, notified) = counting_notify();
        let prep = TilePrep::spawn(Arc::new(OneStreet), notify);
        prep.want(jobs(&[3]));
        let t = recv_blocking(&prep, &notified);
        // Nothing in the style draws `transportation_name`: no mesh, but
        // the candidates are kept.
        assert!(t.mesh.is_none());
        assert!(!t.labels.is_empty());
        assert!(t.labels.iter().all(|c| c.text == "Rue Blatin"));
    }

    #[test]
    fn drop_joins_the_worker() {
        let (s, c) = stub(true);
        let (notify, _n) = counting_notify();
        let prep = TilePrep::spawn(s.clone(), notify);
        prep.want(jobs(&[1, 2, 3]));
        c.entered.recv_timeout(WAIT).expect("worker on the first");
        let release = c.release.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            release.send(()).unwrap();
        });
        let before = Instant::now();
        drop(prep);
        assert!(
            before.elapsed() >= Duration::from_millis(40),
            "did not wait"
        );
        releaser.join().unwrap();
        assert_eq!(s.call_count(), 1, "no call after the drop");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(s.call_count(), 1);
    }
}
