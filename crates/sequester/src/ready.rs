//! Waiting until a service is ready. sequester waits; the caller's [`Probe`] says whether it is ready,
//! so sequester knows no way of being ready, such as HTTP.

use std::thread;
use std::time::{Duration, Instant};

use crate::{Error, Service, ServiceState};

/// Whether a service is ready, as the caller tests it, such as by asking a URL.
pub trait Probe {
    /// Whether the service is ready. `within` is the time left before the wait gives up; a probe
    /// that waits, such as a request, should not wait longer.
    fn ready(&mut self, within: Duration) -> bool;
}

impl<F: FnMut(Duration) -> bool> Probe for F {
    fn ready(&mut self, within: Duration) -> bool {
        self(within)
    }
}

/// How a wait for a service ended. Each time is from the moment the service was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The probe said the service is ready.
    Ready {
        /// When it was ready.
        after: Duration,
    },
    /// The service ended before it was ready.
    Exited {
        /// Its exit code, or `None` when a signal ended it.
        code: Option<i32>,
    },
    /// The limit passed, and the service was still running and not ready.
    NotReady,
}

/// Waits until `probe` says that `service` is ready, the service ends, or `limit` has passed since
/// `since`, the moment the service was started. Each round checks, in order: `interrupted`, whether
/// the service still runs, the limit, then the probe; and sleeps `every` between rounds. The service
/// is left as it is: a caller stops it, or drops it.
pub fn wait_ready(
    service: &mut dyn Service,
    probe: &mut dyn Probe,
    since: Instant,
    limit: Duration,
    every: Duration,
    interrupted: &dyn Fn() -> bool,
) -> Result<Readiness, Error> {
    poll(
        service,
        probe,
        || since.elapsed(),
        limit,
        every,
        interrupted,
    )
}

fn poll(
    service: &mut dyn Service,
    probe: &mut dyn Probe,
    elapsed: impl Fn() -> Duration,
    limit: Duration,
    every: Duration,
    interrupted: &dyn Fn() -> bool,
) -> Result<Readiness, Error> {
    loop {
        if interrupted() {
            return Err(Error::Interrupted);
        }
        if let ServiceState::Exited(code) = service.state()? {
            return Ok(Readiness::Exited { code });
        }
        let before = elapsed();
        if before >= limit {
            return Ok(Readiness::NotReady);
        }
        let ready = probe.ready(limit - before);
        let after = elapsed();
        if interrupted() {
            return Err(Error::Interrupted);
        }
        if after >= limit {
            return Ok(Readiness::NotReady);
        }
        if ready {
            return Ok(Readiness::Ready { after });
        }
        thread::sleep(every.min(limit - after));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Reading, Stopped};

    /// A service that runs for `runs` checks of its state, then exits with `code`.
    struct Counting {
        runs: usize,
        code: Option<i32>,
    }

    impl Service for Counting {
        fn state(&mut self) -> Result<ServiceState, Error> {
            if self.runs == 0 {
                return Ok(ServiceState::Exited(self.code));
            }
            self.runs -= 1;
            Ok(ServiceState::Running)
        }
        fn memory(&mut self) -> Result<Option<Reading>, Error> {
            Ok(None)
        }
        fn tail(&mut self) -> Result<Vec<u8>, Error> {
            Ok(Vec::new())
        }
        fn stop(&mut self) -> Result<Stopped, Error> {
            Ok(Stopped {
                peak_memory: None,
                peak_footprint: None,
                group_peak_memory: None,
                group_peak_footprint: None,
                group_unread: 0,
            })
        }
    }

    fn running() -> Counting {
        Counting {
            runs: usize::MAX,
            code: None,
        }
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn a_probe_cannot_extend_the_deadline_or_ignore_cancellation() {
        use std::cell::Cell;
        for (elapsed, cancel) in [(59, false), (60, false), (61, false), (59, true)] {
            let now = Cell::new(Duration::ZERO);
            let cancelled = Cell::new(false);
            let result = poll(
                &mut running(),
                &mut |_: Duration| {
                    now.set(Duration::from_secs(elapsed));
                    cancelled.set(cancel);
                    true
                },
                || now.get(),
                LONG,
                Duration::ZERO,
                &|| cancelled.get(),
            );
            if cancel {
                assert!(matches!(result, Err(Error::Interrupted)));
            } else if elapsed < 60 {
                assert_eq!(result.unwrap(), Readiness::Ready { after: now.get() });
            } else {
                assert_eq!(result.unwrap(), Readiness::NotReady);
            }
        }
    }

    #[test]
    fn a_probe_that_answers_ends_the_wait_as_ready() {
        let mut asked = 0;
        let mut probe = |_: Duration| {
            asked += 1;
            asked == 3
        };
        let readiness = wait_ready(
            &mut running(),
            &mut probe,
            Instant::now(),
            LONG,
            Duration::ZERO,
            &|| false,
        )
        .unwrap();
        assert!(
            matches!(readiness, Readiness::Ready { .. }),
            "{readiness:?}"
        );
        assert_eq!(asked, 3);
    }

    #[test]
    fn a_service_that_ends_first_is_reported_with_its_code() {
        let mut service = Counting {
            runs: 2,
            code: Some(3),
        };
        let readiness = wait_ready(
            &mut service,
            &mut |_: Duration| false,
            Instant::now(),
            LONG,
            Duration::ZERO,
            &|| false,
        )
        .unwrap();
        assert_eq!(readiness, Readiness::Exited { code: Some(3) });
    }

    #[test]
    fn the_limit_ends_the_wait_as_not_ready() {
        let readiness = wait_ready(
            &mut running(),
            &mut |_: Duration| false,
            Instant::now(),
            Duration::from_millis(20),
            Duration::from_millis(1),
            &|| false,
        )
        .unwrap();
        assert_eq!(readiness, Readiness::NotReady);
    }

    #[test]
    fn the_probe_is_given_no_more_than_the_time_left() {
        let mut given = Duration::MAX;
        let mut probe = |within: Duration| {
            given = within;
            true
        };
        wait_ready(
            &mut running(),
            &mut probe,
            Instant::now(),
            Duration::from_secs(2),
            Duration::ZERO,
            &|| false,
        )
        .unwrap();
        assert!(given <= Duration::from_secs(2), "{given:?}");
    }

    #[test]
    fn an_interruption_ends_the_wait() {
        let error = wait_ready(
            &mut running(),
            &mut |_: Duration| false,
            Instant::now(),
            LONG,
            Duration::ZERO,
            &|| true,
        )
        .unwrap_err();
        assert!(matches!(error, Error::Interrupted), "{error:?}");
    }
}
