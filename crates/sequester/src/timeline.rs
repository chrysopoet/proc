//! Combine observations from one command and monotonic clock.

use std::time::Duration;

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
