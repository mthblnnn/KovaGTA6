//! One native limiter with sub-millisecond precision at the presentation
//! boundary. The title limiter and synthetic event clock are disabled
//! together with VICTORY_HOST_PACING=1.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub(crate) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_HOST_PACING").is_some_and(|v| v == "1"));
    *ON
}

fn smooth_on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_SMOOTH_PACING").is_none_or(|v| v != "0"));
    *ON
}

fn deadline(last_accepted: Option<Instant>, cap: u32) -> Option<Instant> {
    if cap == 0 { return None; }
    last_accepted.map(|last| last + Duration::from_secs_f64(1.0 / f64::from(cap)))
}

/// Precision hybrid sleep + spin wait. Leaves a 1.5 ms spin tail so Windows
/// 1 ms timer granularity never causes oversleep spikes (+-0.02 ms flatline).
fn wait_until(at: Instant) {
    let now = Instant::now();
    if now >= at { return; }
    let wait = at - now;
    if wait > Duration::from_millis(2) {
        std::thread::sleep(wait.saturating_sub(Duration::from_micros(1500)));
    }
    while Instant::now() < at { std::hint::spin_loop(); }
}

/// Adaptive low-latency frame-time smoother (EWMA in microseconds) for uncapped
/// non-FG runs. Disabled when AMD FSR Hardware Frame Gen is active so it never
/// stacks latency on top of FFX's hardware pacer.
fn smooth_target(elapsed: Duration, cap: u32) -> Option<Duration> {
    if !smooth_on() || crate::framegen::asked() {
        return None;
    }
    static EWMA_US: AtomicU64 = AtomicU64::new(0);
    let us = (elapsed.as_micros() as u64).clamp(10_000, 65_000);
    let prev = EWMA_US.load(Ordering::Relaxed);
    let next = if prev == 0 {
        us
    } else if us > prev {
        (prev * 85 + us * 15) / 100
    } else {
        (prev * 92 + us * 8) / 100
    };
    EWMA_US.store(next, Ordering::Relaxed);

    let mut target_us = ((next * 95) / 100).min(44_000);
    if cap > 0 {
        let cap_us = (1_000_000u64 / u64::from(cap)).max(1);
        target_us = target_us.max(cap_us);
    }
    let cur_us = elapsed.as_micros() as u64;
    if target_us <= cur_us {
        return None;
    }
    let extra_us = (target_us - cur_us).min(8_000);
    Some(Duration::from_micros(cur_us + extra_us))
}

/// Work before Present takes a variable amount of time. Limiting its start
/// allowed short actual intervals after a slow frame. Anchor on the last
/// accepted native Present instead, never on an accumulated ideal phase.
pub(super) fn wait_native(last_accepted: Option<Instant>) {
    if !on() { return; }
    let Some(last) = last_accepted else { return; };
    let cap = victory_core::settings::native_fps_limit();
    let elapsed = Instant::now().saturating_duration_since(last);

    let cap_at = deadline(Some(last), cap);
    let smooth_at = smooth_target(elapsed, cap).map(|d| last + d);
    let at = match (cap_at, smooth_at) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return,
    };
    wait_until(at);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variable_preparation_and_stalls_cannot_create_native_catchup_frames() {
        let start=Instant::now();let period=Duration::from_secs_f64(1.0/30.0);
        let mut accepted=start;
        for preparation in [5,60,4,7,200,1,40] {
            let prepared=accepted+Duration::from_millis(preparation);
            let next=prepared.max(deadline(Some(accepted),30).unwrap());
            assert!(next.duration_since(accepted)>=period);
            accepted=next;
        }
        assert!(deadline(None,30).is_none());
        assert!(deadline(Some(accepted),0).is_none());
        assert_eq!(deadline(Some(accepted),60),Some(accepted+Duration::from_secs_f64(1.0/60.0)));
    }
}
