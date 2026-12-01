//! One byte budget shared by loader inputs, decoded work and immutable retained payloads.
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
mod tests;

/// Capacity is reserved before allocation and released only with its owning reservation.
#[derive(Debug)]
pub struct ByteBudget {
    maximum: usize,
    used: AtomicUsize,
    used_peak: AtomicUsize,
}

/// A charge a budget refused: the bytes it asked for, and the bytes in use as it was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub charge_bytes: usize,
    pub used_bytes: usize,
}

/// The last charge a budget refused on a thread, which the thread that joins it adopts.
#[derive(Clone, Copy, Debug, Default)]
pub struct RefusalCarried(Option<(usize, Refusal)>);

thread_local! {
    /// The last charge a budget refused on this thread, with that budget's address, so a holder
    /// reads its own refusal and never another thread's.
    static REFUSED: Cell<Option<(usize, Refusal)>> = const { Cell::new(None) };
}

/// The last charge any budget refused on this thread, for the thread that joins it.
#[must_use]
pub fn refusal_carried() -> RefusalCarried {
    RefusalCarried(REFUSED.get())
}

/// Takes `carried`, the last refusal of a thread this one joined, as this thread's own, where it
/// holds one.
pub fn refusal_adopt(carried: RefusalCarried) {
    if let Some(refused) = carried.0 {
        REFUSED.set(Some(refused));
    }
}

/// Move this owner with the allocation, including into a published immutable buffer.
#[derive(Debug)]
#[must_use]
pub struct ByteReservation {
    budget: Arc<ByteBudget>,
    bytes: usize,
}

impl ByteBudget {
    #[must_use]
    pub fn new(maximum: usize) -> Self {
        Self {
            maximum,
            used: AtomicUsize::new(0),
            used_peak: AtomicUsize::new(0),
        }
    }

    /// Returns no owner when the full allocation cannot fit; it never reserves a prefix.
    pub fn reserve(self: &Arc<Self>, bytes: usize) -> Option<ByteReservation> {
        if !self.charge(bytes) {
            return None;
        }

        Some(ByteReservation {
            budget: Arc::clone(self),
            bytes,
        })
    }

    /// Whether `bytes` fit beside what is reserved, in which case they are now reserved too.
    fn charge(&self, bytes: usize) -> bool {
        let charged = self
            .used
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|total| *total <= self.maximum)
            });
        let before = match charged {
            Ok(before) => before,
            Err(used) => {
                REFUSED.set(Some((
                    self.address(),
                    Refusal {
                        charge_bytes: bytes,
                        used_bytes: used,
                    },
                )));
                return false;
            }
        };

        self.used_peak.fetch_max(before + bytes, Ordering::Relaxed);
        true
    }

    #[must_use]
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }

    /// Largest reserved total recorded by successful calls over this budget's lifetime.
    /// Concurrent `used` and peak reads are independent snapshots; join callers for a final peak.
    /// This measures reservations, excluding uncharged allocations and physical footprint.
    #[must_use]
    pub fn used_peak(&self) -> usize {
        self.used_peak.load(Ordering::Relaxed)
    }

    /// The last charge this budget refused on this thread since `refusal_forget_here`, or none.
    #[must_use]
    pub fn refusal_here(&self) -> Option<Refusal> {
        let (address, refusal) = REFUSED.get()?;
        (address == self.address()).then_some(refusal)
    }

    /// Forgets the charges refused on this thread, as a holder about to charge does, so that
    /// `refusal_here` then names what was refused since.
    pub fn refusal_forget_here(&self) {
        REFUSED.set(None);
    }

    fn address(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    #[must_use]
    pub fn maximum(&self) -> usize {
        self.maximum
    }
}

impl ByteReservation {
    /// Adds `bytes` to this owner when the whole of them fit, as `ByteBudget::reserve` would, so
    /// an allocation built a piece at a time is charged before each piece stays. It never grows by
    /// a prefix.
    #[must_use]
    pub fn grow(&mut self, bytes: usize) -> bool {
        if !self.budget.charge(bytes) {
            return false;
        }

        self.bytes += bytes;
        true
    }

    /// Returns unused preflight room while the actual allocation keeps its owner.
    pub fn shrink_to(&mut self, bytes: usize) {
        assert!(bytes <= self.bytes);
        let released = self.bytes - bytes;
        if released == 0 {
            return;
        }

        let before = self.budget.used.fetch_sub(released, Ordering::AcqRel);
        assert!(before >= released);
        self.bytes = bytes;
    }

    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Whether these bytes count against `budget` itself, not another budget of equal size.
    #[must_use]
    pub fn charged_to(&self, budget: &Arc<ByteBudget>) -> bool {
        Arc::ptr_eq(&self.budget, budget)
    }
}

impl Drop for ByteReservation {
    fn drop(&mut self) {
        let before = self.budget.used.fetch_sub(self.bytes, Ordering::AcqRel);
        assert!(before >= self.bytes);
    }
}
