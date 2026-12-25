// SPDX-License-Identifier: GPL-3.0-or-later
//! Routing jobs a [`NavSession`](super::NavSession) asks its host to run.
use alloc::vec::Vec;
use core::fmt;
use core::mem::discriminant;

use crate::geo::LonLat;
use crate::routing::RouteOptions;

/// At most this many jobs wait to be taken.
pub const MAX_PENDING_JOBS: usize = 4;

/// A routing job for the route of `generation`. A result for any other
/// generation is refused, and so is one whose `seq` is not the job's the
/// session waits for.
#[derive(Clone, Copy, PartialEq)]
pub struct NavJob {
    pub generation: u32,
    /// Numbers every job the session queues, of any kind (wraps).
    pub seq: u32,
    pub kind: NavJobKind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum NavJobKind {
    /// Route again to the trip's destination from `from` (the car is off
    /// the route). `bearing_deg` is the car's heading when known.
    Reroute {
        from: LonLat,
        bearing_deg: Option<f32>,
        options: RouteOptions,
    },
    /// Route from each wrong exit of maneuver `maneuver`.
    Junction { maneuver: u32 },
    /// The same trip with the toll toggle flipped.
    TollAlternative {
        from: LonLat,
        bearing_deg: Option<f32>,
        options: RouteOptions,
    },
}

impl fmt::Debug for NavJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NavJob")
            .field("generation", &self.generation)
            .field("seq", &self.seq)
            .field("kind", &self.kind)
            .finish()
    }
}

impl fmt::Debug for NavJobKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, bearing_deg, options) = match self {
            Self::Junction { maneuver } => {
                return f
                    .debug_struct("Junction")
                    .field("maneuver", maneuver)
                    .finish();
            }
            Self::Reroute {
                bearing_deg,
                options,
                ..
            } => ("Reroute", bearing_deg, options),
            Self::TollAlternative {
                bearing_deg,
                options,
                ..
            } => ("TollAlternative", bearing_deg, options),
        };
        f.debug_struct(name)
            .field("from", &format_args!("<hidden>"))
            .field("bearing_deg", bearing_deg)
            .field("options", options)
            .finish()
    }
}

/// The pending jobs: at most [`MAX_PENDING_JOBS`], at most one of each
/// kind. Allocated once; queueing and taking never reallocate.
pub(crate) struct Jobs(Vec<NavJob>, u32);

impl Jobs {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(MAX_PENDING_JOBS), 0)
    }

    /// Queues a job with the next `seq` and returns that `seq`. It replaces
    /// a pending job of the same kind; when full, the oldest job is dropped.
    pub(crate) fn push(&mut self, generation: u32, kind: NavJobKind) -> u32 {
        let seq = self.1;
        self.1 = seq.wrapping_add(1);
        let job = NavJob {
            generation,
            seq,
            kind,
        };
        let kind = discriminant(&job.kind);
        if let Some(slot) = self.0.iter_mut().find(|j| discriminant(&j.kind) == kind) {
            *slot = job;
            return seq;
        }
        if self.0.len() == MAX_PENDING_JOBS {
            self.0.remove(0);
        }
        self.0.push(job);
        seq
    }

    /// Drops the pending jobs whose kind matches `f`.
    pub(crate) fn cancel(&mut self, f: impl Fn(&NavJobKind) -> bool) {
        self.0.retain(|j| !f(&j.kind));
    }

    /// Drops the jobs of any generation but `generation`.
    pub(crate) fn keep_generation(&mut self, generation: u32) {
        self.0.retain(|j| j.generation == generation);
    }

    /// Moves every pending job, oldest first, to the end of `out`.
    pub(crate) fn take(&mut self, out: &mut Vec<NavJob>) {
        // `append` leaves our buffer in place for the next jobs.
        out.append(&mut self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reroute(lon: f64) -> NavJobKind {
        NavJobKind::Reroute {
            from: LonLat { lon, lat: 48.0 },
            bearing_deg: None,
            options: RouteOptions::ALLOW_ALL,
        }
    }

    #[test]
    fn same_kind_replaces_and_take_keeps_capacity() {
        let mut jobs = Jobs::new();
        let cap = jobs.0.capacity();
        assert_eq!(jobs.push(0, reroute(2.0)), 0);
        assert_eq!(jobs.push(0, NavJobKind::Junction { maneuver: 1 }), 1);
        assert_eq!(jobs.push(1, reroute(3.0)), 2);
        assert_eq!(jobs.0.len(), 2);
        let want = NavJob {
            generation: 1,
            seq: 2,
            kind: reroute(3.0),
        };
        assert!(jobs.0[0] == want, "the newer reroute replaced it");
        jobs.keep_generation(1);
        assert_eq!(jobs.0.len(), 1);
        jobs.cancel(|k| matches!(k, NavJobKind::Reroute { .. }));
        assert!(jobs.0.is_empty());
        jobs.1 = u32::MAX;
        assert_eq!(jobs.push(1, reroute(3.0)), u32::MAX);
        assert_eq!(jobs.1, 0, "seq wraps");
        let mut out = Vec::new();
        jobs.take(&mut out);
        assert_eq!(out.len(), 1);
        assert!(jobs.0.is_empty());
        assert_eq!(jobs.0.capacity(), cap);
    }
}
