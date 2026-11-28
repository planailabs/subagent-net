//! (subnet patch 0026) The one change to regress 0.12.0: a match can be cut
//! short by the sandbox's time limit. The VM arms a deadline for the segment
//! it runs (`arm`); the backtracking loop counts its steps and looks at the
//! clock every 4096 of them (the deadline a millisecond past the limit, so
//! the VM's own check, in whole milliseconds, finds it passed too). Once the deadline has passed, every attempt
//! fails at once (so a catastrophic pattern ends in time, with no match),
//! and the VM's next check of the time limit ends the run with its error.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static TRIPPED: Cell<bool> = const { Cell::new(false) };
    static STEPS: Cell<u32> = const { Cell::new(0) };
}

/// Matching on this thread stops `ms` from now (`None`: never).
pub fn arm(ms: Option<u64>) {
    DEADLINE.with(|d| d.set(ms.map(|ms| Instant::now() + Duration::from_millis(ms))));
    TRIPPED.with(|t| t.set(false));
    STEPS.with(|s| s.set(0));
}

/// Whether the deadline has passed (the match being made fails).
#[inline]
pub(crate) fn tick() -> bool {
    if TRIPPED.with(Cell::get) {
        return true;
    }
    let n = STEPS.with(|s| {
        let n = s.get().wrapping_add(1);
        s.set(n);
        n
    });
    if n % 4096 != 0 {
        return false;
    }
    let past = DEADLINE.with(Cell::get).is_some_and(|d| Instant::now() > d);
    if past {
        TRIPPED.with(|t| t.set(true));
    }
    past
}
