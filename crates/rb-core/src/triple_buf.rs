use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const DIRTY_BIT: u8 = 0b100;
const INDEX_MASK: u8 = 0b011;

struct Shared<T> {
    slots: [UnsafeCell<T>; 3],
    /// Low 2 bits hold the index of the middle (published) slot (0..=2).
    /// Bit 2 (`DIRTY_BIT`) is set when the middle slot contains a frame not yet
    /// read by the consumer.
    middle: AtomicU8,
}

// SAFETY: Access to each of the 3 slots is strictly disjoint between producer
// and consumer: producer exclusively owns `producer.idx`, consumer exclusively
// owns `consumer.idx`, and `middle` transfers ownership atomically via `swap`
// with `AcqRel` ordering.
unsafe impl<T: Send> Send for Shared<T> {}
unsafe impl<T: Send> Sync for Shared<T> {}

/// Single-producer half of a wait-free latest-frame triple buffer.
pub struct TripleProducer<T> {
    shared: Arc<Shared<T>>,
    idx: u8,
}

/// Single-consumer half of a wait-free latest-frame triple buffer.
pub struct TripleConsumer<T> {
    shared: Arc<Shared<T>>,
    idx: u8,
}

/// Creates a wait-free triple buffer holding three pre-initialized slots.
///
/// The producer always overwrites its private slot and atomically publishes it,
/// dropping older unread frames rather than stalling or growing a queue.
pub fn triple_buffer<T: Default>() -> (TripleProducer<T>, TripleConsumer<T>) {
    let shared = Arc::new(Shared {
        slots: [
            UnsafeCell::new(T::default()),
            UnsafeCell::new(T::default()),
            UnsafeCell::new(T::default()),
        ],
        middle: AtomicU8::new(1),
    });
    (
        TripleProducer {
            shared: Arc::clone(&shared),
            idx: 0,
        },
        TripleConsumer { shared, idx: 2 },
    )
}

impl<T> TripleProducer<T> {
    /// Mutable reference to the producer's private back buffer.
    pub fn write_buf(&mut self) -> &mut T {
        // SAFETY: `self.idx` is uniquely owned by this producer until `publish()`.
        unsafe { &mut *self.shared.slots[self.idx as usize].get() }
    }

    /// Publishes the current back buffer and acquires the previous middle slot.
    pub fn publish(&mut self) {
        let new_middle = self.idx | DIRTY_BIT;
        let prev = self.shared.middle.swap(new_middle, Ordering::AcqRel);
        self.idx = prev & INDEX_MASK;
    }
}

impl<T> TripleConsumer<T> {
    /// Returns `Some(&T)` if a newer frame has been published since the last read.
    pub fn take_latest(&mut self) -> Option<&T> {
        let current = self.shared.middle.load(Ordering::Acquire);
        if current & DIRTY_BIT == 0 {
            return None;
        }
        let prev = self.shared.middle.swap(self.idx, Ordering::AcqRel);
        self.idx = prev & INDEX_MASK;
        Some(self.current())
    }

    /// Returns the most recently acquired frame without advancing.
    pub fn current(&self) -> &T {
        // SAFETY: `self.idx` is uniquely owned by this consumer.
        unsafe { &*self.shared.slots[self.idx as usize].get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn drops_old_frames_and_returns_latest() {
        let (mut tx, mut rx) = triple_buffer::<u64>();
        assert!(rx.take_latest().is_none());

        for i in 1..=10 {
            *tx.write_buf() = i;
            tx.publish();
        }
        assert_eq!(rx.take_latest().copied(), Some(10));
        assert!(rx.take_latest().is_none());
        assert_eq!(*rx.current(), 10);
    }

    #[test]
    fn monotonic_under_concurrency() {
        let (mut tx, mut rx) = triple_buffer::<u64>();
        let producer = thread::spawn(move || {
            for i in 1..=50_000u64 {
                *tx.write_buf() = i;
                tx.publish();
            }
        });

        let mut last = 0u64;
        while last < 50_000 {
            if let Some(&v) = rx.take_latest() {
                assert!(v > last, "frame went backwards: {v} <= {last}");
                last = v;
            } else {
                thread::yield_now();
            }
        }
        producer.join().unwrap();
        assert_eq!(last, 50_000);
    }
}
