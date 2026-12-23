//! Rebuild budget + pass-renewal scheduling helpers (extracted from
//! engine.rs, CQ-W-16). Pure time arithmetic: budget caps, jittered
//! backoff, renewal instants — unit-tested in engine::tests via re-export.

use std::time::Duration;

/// How long the engine keeps trying to replace a closed upstream session
/// before it reports the failure to the user. The edge needs a moment to
/// release the previous connection, and a redial that starts too early is
/// answered with an immediate TLS EOF, so retries are spread over this
/// window instead of being burned in one burst.
pub(crate) const REBUILD_BUDGET: Duration = Duration::from_secs(60);

/// Grace period before the first replacement dial. The edge (or a local
/// resolver proxy) drops connections that arrive while the closed session is
/// still being torn down.
pub(crate) const REBUILD_FIRST_DELAY: Duration = Duration::from_millis(1200);

/// Upper bound for the exponential retry backoff.
pub(crate) const REBUILD_MAX_DELAY: Duration = Duration::from_secs(8);

/// REL-W-15: rebuild sleeps are waited in slices so a disconnect (generation
/// bump) or the budget deadline is noticed within this interval instead of
/// after an up-to-8 s uninterruptible sleep.
pub(crate) const REBUILD_SLEEP_SLICE: Duration = Duration::from_millis(250);

/// REL-W-15: do not start a dial (or keep dialling) with less than this much
/// rebuild budget left — a pass refresh / TLS dial capped to a few ms cannot
/// succeed and only prolongs the `Connecting` state.
pub(crate) const REBUILD_MIN_ATTEMPT_REMAINING: Duration = Duration::from_millis(500);

/// REL-W-15: ±20% jitter on a rebuild backoff delay so many clients retrying
/// a sick edge do not do so in lockstep. Deterministic for a given seed
/// (splitmix64 over attempt + wall-clock nanos), which keeps it testable.
pub(crate) fn jittered_rebuild_delay(base: Duration, seed: u64) -> Duration {
    let mut x = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    // Map into [80%, 120%] of the base (in whole milliseconds).
    let base_ms = base.as_millis() as u64;
    if base_ms == 0 {
        return Duration::ZERO;
    }
    let permille = 800 + (x % 401) as u128; // 800..=1200
    let ms = (base_ms as u128 * permille) / 1000;
    Duration::from_millis(ms as u64)
}

/// REL-W-15: cap one attempt phase (pass refresh, edge dial) to whatever
/// rebuild budget remains, so a single attempt cannot overrun the budget by
/// its full phase timeout (previously up to ~35 s past 60 s).
pub(crate) fn cap_phase_timeout(cap: Duration, remaining: Duration) -> Duration {
    cap.min(remaining)
}

/// REL-W-15: how much rebuild budget is left (zero once the deadline passed).
pub(crate) fn rebuild_remaining(deadline: std::time::Instant) -> Duration {
    deadline.saturating_duration_since(std::time::Instant::now())
}

/// When the next pass renewal should fire. Normally two minutes before the
/// current pass expires (Go's `proxyPassRenewLead`); always at least 30 s out
/// so a short-dated pass or retry after a failure can never spin the loop.
pub(crate) fn next_renewal_at(
    expires: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> chrono::DateTime<chrono::Utc> {
    let lead = expires - chrono::Duration::seconds(120);
    let floor = now + chrono::Duration::seconds(30);
    lead.max(floor)
}
