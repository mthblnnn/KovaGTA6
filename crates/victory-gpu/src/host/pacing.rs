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
/// Frame intervals (ms) since the last report, banded for the log: how often a
/// frame came late by more than a tenth, a fifth or a third of the interval,
/// and the longest interval seen. A build that keeps its average while its
/// worst frames double in length reads the same in fps and feels worse; this
/// is where that shows.
///
/// `[late10, late20, late33, frames, longest_us, longest_us_since_report]`.
pub(crate) static JITTER: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Notes the interval between two presents against the `target` the pacer
/// aims at (none: uncapped, so the running mean of accepted frames is what
/// a late frame is measured against).
pub(crate) fn note_interval(interval: Duration, target: Option<Duration>) {
    let us = interval.as_micros() as u64;
    let aimed = match target {
        Some(t) => t.as_micros() as u64,
        None => {
            static MEAN: AtomicU64 = AtomicU64::new(0);
            let prev = MEAN.load(Ordering::Relaxed);
            let next = if prev == 0 { us } else { (prev * 95 + us * 5) / 100 };
            MEAN.store(next, Ordering::Relaxed);
            next
        }
    };
    if aimed == 0 {
        return;
    }
    // A stall the pacer did not cause (a level streaming in) counts up to
    // three intervals, so one 300 ms hitch is one very late frame and not
    // fifteen.
    let overshoot = us.min(aimed.saturating_mul(3)).saturating_sub(aimed);
    JITTER[3].fetch_add(1, Ordering::Relaxed);
    if overshoot.saturating_mul(10) > aimed {
        JITTER[0].fetch_add(1, Ordering::Relaxed);
    }
    if overshoot.saturating_mul(5) > aimed {
        JITTER[1].fetch_add(1, Ordering::Relaxed);
    }
    if overshoot.saturating_mul(3) > aimed {
        JITTER[2].fetch_add(1, Ordering::Relaxed);
    }
    JITTER[4].fetch_max(us, Ordering::Relaxed);
    JITTER[5].fetch_max(us, Ordering::Relaxed);
}

/// A frame that ran past the time it was due settles the pacer on the
/// clock it missed instead of piling its lateness onto the next one
/// (`VICTORY_CATCHUP_SPREAD=0`: never, as before).
///
/// Frames that are all late by a few milliseconds read as 49 fps on a 50 Hz
/// cap even though none of them was slow: the interval limiter adds its
/// whole aim to a frame that was already late, so each one drags further
/// behind. `last`: the present before, `elapsed`: the length of the frame
/// that just ended, `cap`: the intervals a second it aims at (0: none).
pub(crate) fn settle(last: Instant, elapsed: Duration, cap: u32) -> Instant {
    static SPREAD: LazyLock<bool> = LazyLock::new(|| {
        std::env::var_os("VICTORY_CATCHUP_SPREAD").is_none_or(|v| v != "0")
    });
    if !*SPREAD {
        return last;
    }
    let Some(aimed) = deadline(Some(last), cap).map(|at| at.saturating_duration_since(last)) else {
        return last;
    };
    if elapsed >= aimed.saturating_mul(2) {
        // It missed a whole interval and more: the next one starts now.
        return Instant::now();
    }
    last
}

pub(super) fn wait_native(last_accepted: Option<Instant>) {
    if !on() { return; }
    let Some(last) = last_accepted else { return; };
    let cap = victory_core::settings::native_fps_limit();
    let elapsed = Instant::now().saturating_duration_since(last);
    // Paced or not, every present passes here: the one place the worst
    // frames are counted for the log (`JITTER`).
    note_interval(elapsed, deadline(Some(last), cap).map(|at| at.saturating_duration_since(last)));
    let last = settle(last, elapsed, cap);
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

     #[test]
    fn a_frame_that_missed_its_slot_settles_on_the_clock_it_missed() {
        let start = Instant::now();
        let period = Duration::from_millis(20);
        // A little late is still the frame after this one.
        assert_eq!(settle(start, period + Duration::from_millis(3), 50), start);
        // A whole interval behind: the next one starts now, so it is not
        // pushed another period further and the average slides to 49 fps.
        let now = Instant::now();
        let settled = settle(start, period.saturating_mul(2), 50);
        assert!(settled.saturating_duration_since(now) < Duration::from_millis(5));
        // Uncapped, there is no slot to miss.
        assert_eq!(settle(start, Duration::from_millis(500), 0), start);
    }

#[test]
 fn late_frames_are_counted_against_the_interval_the_pacer_aims_at() {
 let before: Vec<u64> = JITTER.iter().map(|c| c.load(Ordering::Relaxed)).collect();
 // Against a 10 ms interval: 12, 13 and 15 ms are late by more than a
 // tenth of it, 13 and 15 by more than a fifth, only 15 by more than a
 // third.
 let aimed = Duration::from_millis(10);
 for ms in [10u64, 12, 13, 15] {
     note_interval(Duration::from_millis(ms), Some(aimed));
 }
 let after: Vec<u64> = JITTER.iter().map(|c| c.load(Ordering::Relaxed)).collect();
 let d: Vec<u64> = before.iter().zip(&after).map(|(b, a)| a - b).collect();
 assert_eq!(d[3], 4, "four intervals counted");
 assert_eq!(d[0], 3, "12, 13 and 15 ms are late by more than a tenth");
 assert_eq!(d[1], 2, "13 and 15 ms are late by more than a fifth");
 assert_eq!(d[2], 1, "only 15 ms is late by more than a third");
 assert_eq!(d[4], 15_000, "the longest interval is kept");
 }
}
