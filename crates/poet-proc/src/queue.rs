//! Bounded lock-free Acquire/Release atomic queues and standard `Mutex` baseline for
//! cross-platform (ARM64 weak-ordering and x86 TSO) worker synchronization.
//!
//! Grounded on `materith/cpu/barriers-and-ordering` (`b8cf236`):
//! - Cache lines on Apple Silicon are `128 B`; producer and consumer cursors are aligned to
//!   `128 B` (`#[repr(align(128))]`) to prevent false sharing.
//! - On ARM64, uncontended Acquire/Release (`ldar`/`stlr`, `ldaddal`) has zero cycle overhead
//!   over relaxed atomics while guaranteeing happens-before visibility that `Ordering::Relaxed`
//!   fails to provide under weak memory ordering.
//! - Under 2-thread same-line contention, LSE atomics scale cleanly whereas OS locks (`Mutex`)
//!   suffer multi-fold contention spikes.
//!
//! This module uses `#![forbid(unsafe_code)]` and zero external dependencies.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

/// 128-byte aligned wrapper to prevent false sharing on Apple Silicon and 64 B x86/ARM64 hosts.
#[repr(align(128))]
#[derive(Debug)]
struct CachePadded<T>(T);

/// Errors returned when constructing or operating bounded queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueError {
    /// Requested capacity must be a power of two and at least 2.
    InvalidCapacity(usize),
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCapacity(cap) => {
                write!(f, "queue capacity must be a power of two >= 2, got {cap}")
            }
        }
    }
}

impl std::error::Error for QueueError {}

/// Safe, zero-dependency, bounded single-producer / single-consumer lock-free `u64` ring queue
/// using strict `Acquire` / `Release` ordering.
///
/// Producer-side data writes happen before `tail.store(..., Ordering::Release)`, and consumer-side
/// `tail.load(Ordering::Acquire)` establishes a strict happens-before edge on ARM64 weak memory
/// architectures (and x86 TSO).
#[derive(Debug)]
pub struct AtomicSpscQueue {
    mask: usize,
    capacity: usize,
    head: CachePadded<AtomicUsize>,
    tail: CachePadded<AtomicUsize>,
    slots: Box<[AtomicU64]>,
}

impl AtomicSpscQueue {
    /// Creates a bounded SPSC ring queue with power-of-two `capacity >= 2`.
    pub fn with_capacity(capacity: usize) -> Result<Self, QueueError> {
        if capacity < 2 || !capacity.is_power_of_two() {
            return Err(QueueError::InvalidCapacity(capacity));
        }
        let slots = (0..capacity)
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Ok(Self {
            mask: capacity - 1,
            capacity,
            head: CachePadded(AtomicUsize::new(0)),
            tail: CachePadded(AtomicUsize::new(0)),
            slots,
        })
    }

    /// Maximum number of elements the queue can hold simultaneously.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Attempts to enqueue `value` without blocking. Returns `Err(value)` when full.
    pub fn try_push(&self, value: u64) -> Result<(), u64> {
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= self.capacity {
            return Err(value);
        }
        self.slots[tail & self.mask].store(value, Ordering::Relaxed);
        self.tail.0.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Attempts to dequeue one element without blocking. Returns `None` when empty.
    #[must_use]
    pub fn try_pop(&self) -> Option<u64> {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let value = self.slots[head & self.mask].load(Ordering::Relaxed);
        self.head.0.store(head.wrapping_add(1), Ordering::Release);
        Some(value)
    }
}

#[derive(Debug)]
struct MpmcSlot {
    seq: AtomicUsize,
    val: AtomicU64,
}

/// Safe, zero-dependency, bounded multi-producer / multi-consumer lock-free `u64` ring queue
/// (Vyukov sequence-stamped design) using strict `Acquire` / `Release` slot publication.
#[derive(Debug)]
pub struct AtomicMpmcQueue {
    mask: usize,
    capacity: usize,
    enqueue_pos: CachePadded<AtomicUsize>,
    dequeue_pos: CachePadded<AtomicUsize>,
    slots: Box<[MpmcSlot]>,
}

impl AtomicMpmcQueue {
    /// Creates a bounded MPMC ring queue with power-of-two `capacity >= 2`.
    pub fn with_capacity(capacity: usize) -> Result<Self, QueueError> {
        if capacity < 2 || !capacity.is_power_of_two() {
            return Err(QueueError::InvalidCapacity(capacity));
        }
        let slots = (0..capacity)
            .map(|i| MpmcSlot {
                seq: AtomicUsize::new(i),
                val: AtomicU64::new(0),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Ok(Self {
            mask: capacity - 1,
            capacity,
            enqueue_pos: CachePadded(AtomicUsize::new(0)),
            dequeue_pos: CachePadded(AtomicUsize::new(0)),
            slots,
        })
    }

    /// Maximum number of elements the queue can hold simultaneously.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Attempts to enqueue `value` without blocking. Returns `Err(value)` when full.
    pub fn try_push(&self, value: u64) -> Result<(), u64> {
        let mut pos = self.enqueue_pos.0.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos & self.mask];
            let seq = slot.seq.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos) as isize;
            if diff == 0 {
                match self.enqueue_pos.0.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        slot.val.store(value, Ordering::Relaxed);
                        slot.seq.store(pos.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(next) => pos = next,
                }
            } else if diff < 0 {
                return Err(value);
            } else {
                pos = self.enqueue_pos.0.load(Ordering::Relaxed);
            }
        }
    }

    /// Attempts to dequeue one element without blocking. Returns `None` when empty.
    #[must_use]
    pub fn try_pop(&self) -> Option<u64> {
        let mut pos = self.dequeue_pos.0.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos & self.mask];
            let seq = slot.seq.load(Ordering::Acquire);
            let expected = pos.wrapping_add(1);
            let diff = seq.wrapping_sub(expected) as isize;
            if diff == 0 {
                match self.dequeue_pos.0.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let value = slot.val.load(Ordering::Relaxed);
                        slot.seq.store(
                            pos.wrapping_add(self.mask).wrapping_add(1),
                            Ordering::Release,
                        );
                        return Some(value);
                    }
                    Err(next) => pos = next,
                }
            } else if diff < 0 {
                return None;
            } else {
                pos = self.dequeue_pos.0.load(Ordering::Relaxed);
            }
        }
    }
}

/// Standard `Mutex<VecDeque<u64>>` bounded queue baseline for direct comparison with
/// [`AtomicSpscQueue`] and [`AtomicMpmcQueue`].
#[derive(Debug)]
pub struct MutexQueue {
    capacity: usize,
    inner: Mutex<VecDeque<u64>>,
}

impl MutexQueue {
    /// Creates a bounded `Mutex`-protected queue with power-of-two `capacity >= 2`.
    pub fn with_capacity(capacity: usize) -> Result<Self, QueueError> {
        if capacity < 2 || !capacity.is_power_of_two() {
            return Err(QueueError::InvalidCapacity(capacity));
        }
        Ok(Self {
            capacity,
            inner: Mutex::new(VecDeque::with_capacity(capacity)),
        })
    }

    /// Maximum number of elements the queue can hold simultaneously.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Attempts to enqueue `value` without blocking. Returns `Err(value)` when full.
    pub fn try_push(&self, value: u64) -> Result<(), u64> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= self.capacity {
            return Err(value);
        }
        guard.push_back(value);
        Ok(())
    }

    /// Attempts to dequeue one element without blocking. Returns `None` when empty.
    #[must_use]
    pub fn try_pop(&self) -> Option<u64> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn rejects_invalid_capacities() {
        for bad in [0, 1, 3, 5, 6] {
            assert_eq!(
                AtomicSpscQueue::with_capacity(bad).unwrap_err(),
                QueueError::InvalidCapacity(bad)
            );
            assert_eq!(
                AtomicMpmcQueue::with_capacity(bad).unwrap_err(),
                QueueError::InvalidCapacity(bad)
            );
            assert_eq!(
                MutexQueue::with_capacity(bad).unwrap_err(),
                QueueError::InvalidCapacity(bad)
            );
        }
    }

    #[test]
    fn spsc_acquire_release_preserves_happens_before_sideband_publication_on_arm64() {
        // Side-band payload array written with Relaxed by producer, published via SPSC queue
        // Release store, and verified by consumer after Acquire load, with a return SPSC queue
        // handing buffer ownership back to the producer so recycled slots never race.
        // On ARM64 weak ordering, missing Acquire/Release in either direction permits observing
        // stale sideband payloads.
        const SLOTS: usize = 64;
        const ITEMS: u64 = 100_000;

        let to_consumer = Arc::new(AtomicSpscQueue::with_capacity(SLOTS).unwrap());
        let to_producer = Arc::new(AtomicSpscQueue::with_capacity(SLOTS).unwrap());
        let sideband: Arc<Vec<AtomicU64>> =
            Arc::new((0..SLOTS).map(|_| AtomicU64::new(0)).collect());

        // Seed all buffer indices in the free-list queue before starting threads.
        for idx in 0..SLOTS {
            to_producer.try_push(idx as u64).unwrap();
        }

        let tc = Arc::clone(&to_consumer);
        let tp = Arc::clone(&to_producer);
        let sp = Arc::clone(&sideband);
        let producer = thread::spawn(move || {
            for seq in 1..=ITEMS {
                // Acquire free slot index returned by consumer (happens-after consumer read).
                let idx = loop {
                    if let Some(i) = tp.try_pop() {
                        break i as usize;
                    }
                    thread::yield_now();
                };
                let expected = seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A;
                sp[idx].store(expected, Ordering::Relaxed);
                let token = (seq << 8) | (idx as u64);
                while tc.try_push(token).is_err() {
                    thread::yield_now();
                }
            }
        });

        let mut received = 0u64;
        let mut xor_acc = 0u64;
        while received < ITEMS {
            if let Some(token) = to_consumer.try_pop() {
                let seq = token >> 8;
                let idx = (token & 0xFF) as usize;
                received += 1;
                assert_eq!(seq, received, "SPSC FIFO order violated");
                let observed = sideband[idx].load(Ordering::Relaxed);
                let expected = seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xA5A5_5A5A;
                assert_eq!(
                    observed, expected,
                    "happens-before publication visibility violated at seq={seq}"
                );
                xor_acc ^= observed;
                // Release slot ownership back to producer only after reading sideband payload.
                while to_producer.try_push(idx as u64).is_err() {
                    thread::yield_now();
                }
            } else {
                thread::yield_now();
            }
        }
        producer.join().unwrap();
        assert_eq!(received, ITEMS);
        assert_ne!(xor_acc, 0);
    }

    #[test]
    fn mpmc_and_mutex_queues_deliver_exact_message_parity_under_contended_workers() {
        const WORKERS: u64 = 4;
        const PER_WORKER: u64 = 25_000;
        const TOTAL: u64 = WORKERS * PER_WORKER;

        let expected_sum: u128 = (1..=TOTAL).map(u128::from).sum();
        let expected_xor: u64 = (1..=TOTAL).fold(0u64, |acc, v| acc ^ v);

        // 1. AtomicMpmcQueue contended 4x4 stress test.
        let mpmc = Arc::new(AtomicMpmcQueue::with_capacity(256).unwrap());
        let mut prod = Vec::new();
        for w in 0..WORKERS {
            let q = Arc::clone(&mpmc);
            prod.push(thread::spawn(move || {
                let start = w * PER_WORKER + 1;
                for v in start..(start + PER_WORKER) {
                    while q.try_push(v).is_err() {
                        thread::yield_now();
                    }
                }
            }));
        }
        let consumed = Arc::new(AtomicU64::new(0));
        let mut cons = Vec::new();
        for _ in 0..WORKERS {
            let q = Arc::clone(&mpmc);
            let done = Arc::clone(&consumed);
            cons.push(thread::spawn(move || {
                let mut sum = 0u128;
                let mut xor = 0u64;
                loop {
                    if let Some(v) = q.try_pop() {
                        sum += u128::from(v);
                        xor ^= v;
                        done.fetch_add(1, Ordering::AcqRel);
                    } else if done.load(Ordering::Acquire) >= TOTAL {
                        break;
                    } else {
                        thread::yield_now();
                    }
                }
                (sum, xor)
            }));
        }
        for p in prod {
            p.join().unwrap();
        }
        let mut got_sum = 0u128;
        let mut got_xor = 0u64;
        for c in cons {
            let (s, x) = c.join().unwrap();
            got_sum += s;
            got_xor ^= x;
        }
        assert_eq!(got_sum, expected_sum, "MPMC sum parity mismatch");
        assert_eq!(got_xor, expected_xor, "MPMC xor parity mismatch");

        // 2. MutexQueue contended 4x4 baseline parity test.
        let mq = Arc::new(MutexQueue::with_capacity(256).unwrap());
        let mut mprod = Vec::new();
        for w in 0..WORKERS {
            let q = Arc::clone(&mq);
            mprod.push(thread::spawn(move || {
                let start = w * PER_WORKER + 1;
                for v in start..(start + PER_WORKER) {
                    while q.try_push(v).is_err() {
                        thread::yield_now();
                    }
                }
            }));
        }
        let mdone = Arc::new(AtomicU64::new(0));
        let mut mcons = Vec::new();
        for _ in 0..WORKERS {
            let q = Arc::clone(&mq);
            let done = Arc::clone(&mdone);
            mcons.push(thread::spawn(move || {
                let mut sum = 0u128;
                let mut xor = 0u64;
                loop {
                    if let Some(v) = q.try_pop() {
                        sum += u128::from(v);
                        xor ^= v;
                        done.fetch_add(1, Ordering::AcqRel);
                    } else if done.load(Ordering::Acquire) >= TOTAL {
                        break;
                    } else {
                        thread::yield_now();
                    }
                }
                (sum, xor)
            }));
        }
        for p in mprod {
            p.join().unwrap();
        }
        let mut msum = 0u128;
        let mut mxor = 0u64;
        for c in mcons {
            let (s, x) = c.join().unwrap();
            msum += s;
            mxor ^= x;
        }
        assert_eq!(msum, expected_sum, "MutexQueue sum parity mismatch");
        assert_eq!(mxor, expected_xor, "MutexQueue xor parity mismatch");
    }
}
