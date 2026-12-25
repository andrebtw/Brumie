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
/// generation is refused.
#[derive(Clone, Copy, PartialEq)]
pub struct NavJob {
    pub generation: u32,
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
pub(crate) struct Jobs(Vec<NavJob>);

impl Jobs {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(MAX_PENDING_JOBS))
    }

    /// Queues `job`, replacing a pending job of the same kind. When full,
    /// the oldest job is dropped.
    pub(crate) fn push(&mut self, job: NavJob) {
        let kind = discriminant(&job.kind);
        if let Some(slot) = self.0.iter_mut().find(|j| discriminant(&j.kind) == kind) {
            *slot = job;
            return;
        }
        if self.0.len() == MAX_PENDING_JOBS {
            self.0.remove(0);
        }
        self.0.push(job);
    }

    /// Drops the pending `Reroute`, if any.
    pub(crate) fn cancel_reroute(&mut self) {
        self.0
            .retain(|j| !matches!(j.kind, NavJobKind::Reroute { .. }));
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

    fn reroute(generation: u32, lon: f64) -> NavJob {
        NavJob {
            generation,
            kind: NavJobKind::Reroute {
                from: LonLat { lon, lat: 48.0 },
                bearing_deg: None,
                options: RouteOptions::ALLOW_ALL,
            },
        }
    }

    #[test]
    fn same_kind_replaces_and_take_keeps_capacity() {
        let mut jobs = Jobs::new();
        let cap = jobs.0.capacity();
        jobs.push(reroute(0, 2.0));
        jobs.push(NavJob {
            generation: 0,
            kind: NavJobKind::Junction { maneuver: 1 },
        });
        jobs.push(reroute(1, 3.0));
        assert_eq!(jobs.0.len(), 2);
        assert!(
            jobs.0[0] == reroute(1, 3.0),
            "the newer reroute replaced it"
        );
        jobs.keep_generation(1);
        assert_eq!(jobs.0.len(), 1);
        jobs.cancel_reroute();
        assert!(jobs.0.is_empty());
        jobs.push(reroute(1, 3.0));
        let mut out = Vec::new();
        jobs.take(&mut out);
        assert_eq!(out.len(), 1);
        assert!(jobs.0.is_empty());
        assert_eq!(jobs.0.capacity(), cap);
    }
}
