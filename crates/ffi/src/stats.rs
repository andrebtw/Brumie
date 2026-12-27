// SPDX-License-Identifier: GPL-3.0-or-later
//! Frame timing for the debug overlay: frame rate, 95th percentile frame
//! interval and time spent drawing, over the last [`STATS_WINDOW`] frames.
//!
//! Fixed arrays only: recording a frame never allocates, and neither does
//! reading the stats (the percentile sorts a copy on the stack). Only
//! durations are kept, nothing about what was drawn.

/// Frame intervals kept: the stats cover the last this many frames.
pub const STATS_WINDOW: usize = 120;

/// An interval longer than this empties the window: the map was idle (no
/// frame was needed), which is not a slow frame.
pub const STATS_GAP_RESET_MS: f32 = 100.0;

/// Frame timing over the window. All zero but `frames` while the window is
/// empty (before two consecutive frames, or after an idle gap).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct FrameStats {
    /// Frames per second: 1000 / mean interval.
    pub fps: f32,
    /// 95th percentile of the interval between consecutive frames, in ms.
    pub p95_interval_ms: f32,
    /// 95th percentile of the time spent in `render_frame`, in ms.
    pub p95_render_ms: f32,
    /// 95th percentile of the time spent placing labels, in ms (part of
    /// `p95_render_ms`).
    pub p95_label_ms: f32,
    /// Frames drawn since the map was created (never reset).
    pub frames: u64,
}

/// Ring buffer of frame intervals and render times.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameTimer {
    intervals_ms: [f32; STATS_WINDOW],
    render_ms: [f32; STATS_WINDOW],
    label_ms: [f32; STATS_WINDOW],
    /// Samples held (at most [`STATS_WINDOW`]).
    len: usize,
    /// Where the next sample goes.
    next: usize,
    /// Frame time of the previous drawn frame, for the next interval.
    previous_frame_nanos: Option<i64>,
    frames: u64,
}

impl FrameTimer {
    pub(crate) const fn new() -> Self {
        FrameTimer {
            intervals_ms: [0.0; STATS_WINDOW],
            render_ms: [0.0; STATS_WINDOW],
            label_ms: [0.0; STATS_WINDOW],
            len: 0,
            next: 0,
            previous_frame_nanos: None,
            frames: 0,
        }
    }

    /// Records a drawn frame: its Choreographer time and the wall time spent
    /// drawing it (`label_ms` of it placing labels).
    ///
    /// The interval to the previous frame goes into the window with this
    /// frame's render time. The first frame has no interval; an interval
    /// over [`STATS_GAP_RESET_MS`] (or not positive) empties the window
    /// instead. The frame counter counts every frame.
    pub(crate) fn record(&mut self, frame_time_nanos: i64, render_ms: f32, label_ms: f32) {
        self.frames += 1;
        let previous = self.previous_frame_nanos.replace(frame_time_nanos);
        let Some(previous) = previous else {
            return;
        };
        let interval_ms = (frame_time_nanos.saturating_sub(previous) as f64 / 1e6) as f32;
        if !(interval_ms > 0.0 && interval_ms <= STATS_GAP_RESET_MS) {
            self.len = 0;
            self.next = 0;
            return;
        }
        self.intervals_ms[self.next] = interval_ms;
        self.render_ms[self.next] = render_ms;
        self.label_ms[self.next] = label_ms;
        self.next = (self.next + 1) % STATS_WINDOW;
        self.len = (self.len + 1).min(STATS_WINDOW);
    }

    /// Frames recorded so far.
    pub(crate) fn frames(&self) -> u64 {
        self.frames
    }

    pub(crate) fn stats(&self) -> FrameStats {
        let n = self.len;
        let (fps, p95_interval_ms, p95_render_ms, p95_label_ms) = if n == 0 {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            // The samples sit in slots 0..n whether or not the ring wrapped
            // (it only wraps when full).
            let intervals = &self.intervals_ms[..n];
            let sum: f64 = intervals.iter().map(|&ms| f64::from(ms)).sum();
            let fps = (1000.0 * n as f64 / sum) as f32;
            (
                fps,
                p95(intervals),
                p95(&self.render_ms[..n]),
                p95(&self.label_ms[..n]),
            )
        };
        FrameStats {
            fps,
            p95_interval_ms,
            p95_render_ms,
            p95_label_ms,
            frames: self.frames,
        }
    }
}

/// Nearest-rank 95th percentile of 1..=[`STATS_WINDOW`] samples, sorted in
/// a copy on the stack.
fn p95(samples: &[f32]) -> f32 {
    let mut sorted = [0.0f32; STATS_WINDOW];
    let sorted = &mut sorted[..samples.len()];
    sorted.copy_from_slice(samples);
    sorted.sort_unstable_by(f32::total_cmp);
    // Rank ceil(0.95 n), 1-based.
    let rank = (samples.len() * 95).div_ceil(100);
    sorted[rank.max(1) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8.333 ms: one frame at 120 Hz.
    const FRAME_120HZ_NANOS: i64 = 8_333_333;

    /// Records `n` frames `interval` apart after `t`, returns the last time.
    fn feed(timer: &mut FrameTimer, mut t: i64, n: usize, interval: i64) -> i64 {
        for _ in 0..n {
            t += interval;
            timer.record(t, 2.0, 0.5);
        }
        t
    }

    #[test]
    fn steady_120hz() {
        let mut timer = FrameTimer::new();
        timer.record(0, 2.0, 0.5);
        feed(&mut timer, 0, 200, FRAME_120HZ_NANOS);
        let s = timer.stats();
        assert!((119.5..=120.5).contains(&s.fps), "fps {}", s.fps);
        assert!(
            (8.3..=8.4).contains(&s.p95_interval_ms),
            "p95 {}",
            s.p95_interval_ms
        );
        assert_eq!(s.p95_render_ms, 2.0);
        assert_eq!(s.p95_label_ms, 0.5);
        assert_eq!(s.frames, 201);
    }

    #[test]
    fn one_slow_frame_in_window() {
        let mut timer = FrameTimer::new();
        timer.record(0, 2.0, 0.5);
        let t = feed(&mut timer, 0, 60, FRAME_120HZ_NANOS);
        let t = feed(&mut timer, t, 1, 30_000_000);
        feed(&mut timer, t, 59, FRAME_120HZ_NANOS);
        let s = timer.stats();
        assert!(
            (8.3..=8.4).contains(&s.p95_interval_ms),
            "p95 {}",
            s.p95_interval_ms
        );
        // The slow frame lowers the mean rate a little.
        assert!(s.fps < 120.0 && s.fps > 115.0, "fps {}", s.fps);
    }

    #[test]
    fn stats_reset_after_gap() {
        let mut timer = FrameTimer::new();
        timer.record(0, 2.0, 0.5);
        let t = feed(&mut timer, 0, 120, FRAME_120HZ_NANOS);
        assert!(timer.stats().fps > 119.0);
        feed(&mut timer, t, 1, 2_000_000_000);
        let s = timer.stats();
        assert_eq!(s.fps, 0.0);
        assert_eq!(s.p95_interval_ms, 0.0);
        assert_eq!(s.p95_render_ms, 0.0);
        assert_eq!(s.p95_label_ms, 0.0);
        assert_eq!(s.frames, 122);
        assert_eq!(timer.frames(), 122);
    }

    #[test]
    fn window_refills_after_gap() {
        let mut timer = FrameTimer::new();
        timer.record(0, 2.0, 0.5);
        let t = feed(&mut timer, 0, 10, 16_666_667);
        let t = feed(&mut timer, t, 1, 500_000_000);
        feed(&mut timer, t, 3, FRAME_120HZ_NANOS);
        let s = timer.stats();
        assert!((119.5..=120.5).contains(&s.fps), "fps {}", s.fps);
    }

    #[test]
    fn empty_and_single_frame() {
        let mut timer = FrameTimer::new();
        assert_eq!(timer.stats().fps, 0.0);
        timer.record(5, 3.0, 1.0);
        // One frame has no interval yet.
        let s = timer.stats();
        assert_eq!(s.fps, 0.0);
        assert_eq!(s.frames, 1);
    }
}
