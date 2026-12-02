//! Opt-in, buffered per-Present measurements. These are submission timestamps,
//! not measurements of photon latency or frames actually scanned out by DWM.
use std::io::{BufWriter, Write};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

struct Trace { file: BufWriter<std::fs::File>, start: Option<Instant>, flushed: Instant }
static TRACE: LazyLock<Mutex<Option<Trace>>> = LazyLock::new(|| {
    let trace = std::env::var_os("VICTORY_PRESENT_TRACE").and_then(|path| {
        let mut file = BufWriter::new(std::fs::File::create(path).ok()?);
        writeln!(file, "t_ms,generated,interval_ms,draws_total,pso_pending,shaders_translated").ok()?;
        let now = Instant::now();
        Some(Trace { file, start: None, flushed: now })
    });
    Mutex::new(trace)
});

pub(super) fn present(generated: bool, interval_ms: f64, accepted_at: Instant) {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_PRESENT_TRACE").is_some());
    if !*ENABLED { return; }
    let mut trace = TRACE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = trace.as_mut() else { return; };
    let start = *t.start.get_or_insert(accepted_at);
    let _ = writeln!(t.file, "{:.3},{},{:.4},{},{},{}", accepted_at.saturating_duration_since(start).as_secs_f64()*1000.0,
        u8::from(generated), interval_ms, crate::draw::drawn(), crate::pipeline::pending_pipelines(),
        crate::shader_cache::counts().1);
    if t.flushed.elapsed() >= Duration::from_secs(1) {
        let _ = t.file.flush();
        t.flushed = Instant::now();
    }
}
