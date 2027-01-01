use std::num::NonZeroU32;
use std::time::{Duration, Instant};

// Keep fractional bytes between requests. Rounding the interval of one byte
// down to whole nanoseconds can almost double a fast connection's allowance.
const UNITS_PER_BYTE: u128 = 1_000_000_000;

pub(crate) struct Budget {
    credit: u128,
    last: Instant,
}

impl Budget {
    pub(crate) fn full(capacity: u32, now: Instant) -> Self {
        Self {
            credit: u128::from(capacity) * UNITS_PER_BYTE,
            last: now,
        }
    }

    pub(crate) fn take(
        &mut self,
        bps: NonZeroU32,
        capacity: u32,
        bytes: NonZeroU32,
        now: Instant,
    ) -> Result<(), Duration> {
        debug_assert!(bytes.get() <= capacity);
        let rate = u128::from(bps.get());
        let cost = u128::from(bytes.get()) * UNITS_PER_BYTE;
        let ceiling = u128::from(capacity) * UNITS_PER_BYTE;
        let elapsed = now.saturating_duration_since(self.last).as_nanos();
        self.last = self.last.max(now);
        self.credit = (self.credit + elapsed * rate).min(ceiling);
        if self.credit < cost {
            // Charge only on success. Cancellation never reserves future bytes.
            let nanos = (cost - self.credit).div_ceil(rate);
            // Even u32::MAX bytes at one byte per second fits in u64 nanoseconds.
            return Err(Duration::from_nanos(nanos as u64));
        }
        self.credit -= cost;
        Ok(())
    }
}
