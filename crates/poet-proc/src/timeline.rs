//! Combine observations from one command and monotonic clock.

use std::time::Duration;

/// One synchronized sampling round across all workers. Neither summed
/// counter establishes how many physical pages are shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    /// Round timestamp relative to one monotonic origin.
    pub at: Duration,
    /// Sum of current resident sizes, including repeated mappings.
    pub resident: u64,
    /// Sum of current physical footprints when supported for every member.
    pub footprint: Option<u64>,
    /// Independent sharing measurement, absent without a platform source.
    pub shared: Option<u64>,
}

impl Group {
    /// Combine one reading per member in the same round. Reject empty,
    /// incomplete or overflowing totals. Never pass individual lifetime peaks.
    pub fn sample(
        at: Duration,
        members: &[Option<crate::Reading>],
        shared: Option<u64>,
    ) -> Option<Self> {
        if members.is_empty() {
            return None;
        }
        let mut resident = 0_u64;
        let mut footprint = Some(0_u64);
        for &reading in members {
            let current = reading?;
            resident = resident.checked_add(current.resident)?;
            footprint = footprint
                .zip(current.footprint)
                .and_then(|(a, b)| a.checked_add(b));
        }
        Some(Self {
            at,
            resident,
            footprint,
            shared,
        })
    }
}

/// The child population, including descendants that outlive their parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Children {
    /// Confirmed no children during this run.
    None,
    /// The last known child exited and tracking was complete.
    LastExit(Duration),
    /// A child is still alive or coverage is uncertain.
    Unknown,
}

/// Host observations. Durations are relative to the original request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifetime {
    /// Cancellation confirmed before spawning any process.
    NotStarted(Duration),
    /// The host dispatched a command, even if later cancelled.
    Started {
        /// Observed parent exit.
        parent_exit: Option<Duration>,
        /// Completeness and last observed child exit.
        children: Children,
        /// Time the host confirmed the entire tracked group empty.
        empty: Option<Duration>,
        /// Time of the last successful resource reading.
        sampled_through: Option<Duration>,
    },
}

impl Lifetime {
    /// Last exit of a fully observed tree, independent of sample coverage.
    pub fn last_exit(self) -> Option<Duration> {
        let Self::Started {
            parent_exit,
            children,
            ..
        } = self
        else {
            return None;
        };
        match children {
            Children::None => parent_exit,
            Children::LastExit(child) => Some(parent_exit?.max(child)),
            Children::Unknown => None,
        }
    }

    /// Earliest confirmed release. Contradictions or missing exit evidence
    /// leave the permit held. A memory observation cannot prove release.
    pub fn release_at(self) -> Option<Duration> {
        match self {
            Self::NotStarted(at) => Some(at),
            Self::Started { empty, .. } => {
                let last = self.last_exit()?;
                empty.filter(|at| *at >= last)
            }
        }
    }

    /// Whether sampling reached the last exit. This says nothing about peaks
    /// between samples. A missing reading stays unknown.
    pub fn final_sample_covered(self) -> Option<bool> {
        let Self::Started {
            sampled_through, ..
        } = self
        else {
            return None;
        };
        Some(sampled_through? >= self.last_exit()?)
    }
}
