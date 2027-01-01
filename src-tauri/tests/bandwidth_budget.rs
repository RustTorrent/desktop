//! Exercise the vendored limiter without depending on the Windows timer frequency.
#[path = "../../vendor/librqbit/src/limits/budget.rs"]
mod budget;

use budget::Budget;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

const BLOCK: u32 = 16 * 1024;

fn size(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap()
}

#[test]
fn fast_rates_replenish_exactly_one_second_of_bytes() {
    for kib in [16, 17, 10_001, 102_400, 512_000, 976_562] {
        let now = Instant::now();
        let capacity = kib * 1024;
        let rate = size(capacity);
        let mut allowance = Budget::full(capacity, now);
        allowance.take(rate, capacity, rate, now).unwrap();
        let before = now + Duration::from_nanos(999_999_999);
        assert_eq!(allowance.take(rate, capacity, rate, before), Err(Duration::from_nanos(1)));
        allowance.take(rate, capacity, rate, now + Duration::from_secs(1)).unwrap();
        assert!(allowance.take(rate, capacity, size(1), now + Duration::from_secs(1)).is_err());
    }
}

#[test]
fn many_small_requests_never_lose_fractional_credit_or_spend_it_twice() {
    let now = Instant::now();
    let rate = size(512_000 * 1024);
    let mut allowance = Budget::full(rate.get(), now);
    allowance.take(rate, rate.get(), rate, now).unwrap();
    for tick in 1..=10_000 {
        // At 500 MiB/s, a full 16 KiB block takes exactly 31,250 ns.
        let at = now + Duration::from_nanos(tick * 31_250);
        let early = at - Duration::from_nanos(1);
        assert_eq!(allowance.take(rate, rate.get(), size(BLOCK), early), Err(Duration::from_nanos(1)));
        allowance.take(rate, rate.get(), size(BLOCK), at).unwrap();
        assert_eq!(allowance.take(rate, rate.get(), size(1), at), Err(Duration::from_nanos(2)));
    }
}

#[test]
fn cancelling_a_wait_keeps_the_credit_and_idle_time_cannot_inflate_the_burst() {
    let now = Instant::now();
    let rate = size(1024);
    let mut allowance = Budget::full(BLOCK, now);
    allowance.take(rate, BLOCK, size(BLOCK), now).unwrap();
    let later = now + Duration::from_secs(1);
    assert_eq!(allowance.take(rate, BLOCK, size(BLOCK), later), Err(Duration::from_secs(15)));
    allowance.take(rate, BLOCK, size(1024), later).unwrap();
    let idle = now + Duration::from_secs(3600);
    allowance.take(rate, BLOCK, size(BLOCK), idle).unwrap();
    assert_eq!(allowance.take(rate, BLOCK, size(BLOCK), idle), Err(Duration::from_secs(16)));
}
