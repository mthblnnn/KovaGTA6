//! Pure-Rust benchmark and telemetry analyzer with full 1% low, min/max FPS,
//! RAM/VRAM/Shared-VRAM tracking, bottleneck diagnosis, and stability scoring.

use std::path::Path;

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Sample {
    pub fps: f64,
    pub ms: f64,
    pub cpu_prep_ms: f64,
    pub gpu_ms: f64,
    pub copy_ms: f64,
    pub copy_mb: f64,
    pub tex_ms: f64,
    pub tex_mb: f64,
    pub back_ms: f64,
    #[allow(dead_code)]
    pub back_mb: f64,
    pub draws: u64,
    pub dropped: u64,
    pub low_1pct: Option<f64>,
    pub ram_gb: Option<f64>,
    pub vram_gb: Option<f64>,
    pub shared_gb: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub label: String,
    pub total_samples: usize,
    pub world_samples: usize,
    pub fps_median: f64,
    pub fps_avg: f64,
    pub fps_min: f64,
    pub fps_max: f64,
    pub fps_low_1pct: f64,
    pub fps_p10: f64,
    pub ms_median: f64,
    pub ms_p95: f64,
    pub ms_p99: f64,
    pub cpu_prep_median: f64,
    pub gpu_median: f64,
    pub copy_ms_median: f64,
    pub copy_mb_median: f64,
    pub tex_ms_median: f64,
    pub tex_mb_median: f64,
    pub back_ms_median: f64,
    pub draws_median: u64,
    pub dropped_median: u64,
    pub ram_gb_peak: Option<f64>,
    pub vram_gb_peak: Option<f64>,
    pub shared_gb_peak: Option<f64>,
    pub bottleneck: &'static str,
    pub stability_score: f64,
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_number_before(line: &str, needle: &str) -> Option<f64> {
    let idx = line.find(needle)?;
    let prefix = line[..idx].trim_end();
    let token = prefix
        .rsplit(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()?;
    token.parse::<f64>().ok()
}

fn parse_number_after(line: &str, needle: &str) -> Option<f64> {
    let idx = line.find(needle)?;
    let rest = line[idx + needle.len()..].trim_start();
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    token.parse::<f64>().ok()
}

/// Parses one frame-rate log line emitted by `victory-gpu::host::Meter`.
pub fn parse_log_line(raw: &str) -> Option<Sample> {
    let line = strip_ansi(raw);
    let fps = parse_number_before(&line, " fps, ")?;
    let ms = parse_number_before(&line, " ms/frame")?;
    let draws = parse_number_before(&line, " draws/frame")? as u64;

    let cpu_prep_ms = parse_number_before(&line, " preparing:").unwrap_or(0.0);
    let gpu_ms = parse_number_before(&line, " on the GPU").unwrap_or(0.0);
    let copy_ms = parse_number_after(&line, "copies ").unwrap_or(0.0);
    let copy_mb = line
        .find("copies ")
        .and_then(|i| parse_number_before(&line[i..], " MB, textures"))
        .unwrap_or(0.0);
    let tex_ms = parse_number_after(&line, "textures ").unwrap_or(0.0);
    let tex_mb = line
        .find("textures ")
        .and_then(|i| parse_number_before(&line[i..], " MB;"))
        .unwrap_or(0.0);
    let back_ms = parse_number_before(&line, " copying back").unwrap_or(0.0);
    let back_mb = parse_number_after(&line, "copying back ").unwrap_or(0.0);
    let dropped = parse_number_after(&line, "dropped ").unwrap_or(0.0) as u64;
    let low_1pct = parse_number_after(&line, "1%low=");
    let ram_gb = parse_number_after(&line, "ram_gb=");
    let vram_gb = parse_number_after(&line, "vram_gb=");
    let shared_gb = parse_number_after(&line, "shared_gb=");

    Some(Sample {
        fps,
        ms,
        cpu_prep_ms,
        gpu_ms,
        copy_ms,
        copy_mb,
        tex_ms,
        tex_mb,
        back_ms,
        back_mb,
        draws,
        dropped,
        low_1pct,
        ram_gb,
        vram_gb,
        shared_gb,
    })
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 * p).floor() as usize).min(sorted.len() - 1);
    sorted[idx]
}

fn median_f64(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    percentile(&v, 0.5)
}

pub fn summarize(samples: &[Sample], label: &str, min_draws: u64) -> Option<Summary> {
    let world: Vec<&Sample> = samples.iter().filter(|s| s.draws >= min_draws).collect();
    if world.is_empty() {
        return None;
    }

    let mut fps: Vec<f64> = world.iter().map(|s| s.fps).collect();
    fps.sort_by(f64::total_cmp);
    let mut ms: Vec<f64> = world.iter().map(|s| s.ms).collect();
    ms.sort_by(f64::total_cmp);
    let mut draws: Vec<u64> = world.iter().map(|s| s.draws).collect();
    draws.sort_unstable();
    let mut dropped: Vec<u64> = world.iter().map(|s| s.dropped).collect();
    dropped.sort_unstable();

    let cpu_prep_median = median_f64(world.iter().map(|s| s.cpu_prep_ms).collect());
    let gpu_median = median_f64(world.iter().map(|s| s.gpu_ms).collect());
    let copy_ms_median = median_f64(world.iter().map(|s| s.copy_ms).collect());
    let copy_mb_median = median_f64(world.iter().map(|s| s.copy_mb).collect());
    let tex_ms_median = median_f64(world.iter().map(|s| s.tex_ms).collect());
    let tex_mb_median = median_f64(world.iter().map(|s| s.tex_mb).collect());
    let back_ms_median = median_f64(world.iter().map(|s| s.back_ms).collect());

    let lows: Vec<f64> = world.iter().filter_map(|s| s.low_1pct).collect();
    let fps_low_1pct = if !lows.is_empty() {
        median_f64(lows)
    } else {
        // Fallback: 1% low from p99 frame time.
        let p99_ms = percentile(&ms, 0.99);
        if p99_ms > 0.01 { 1000.0 / p99_ms } else { fps[0] }
    };
    let ram_gb_peak = world
        .iter()
        .filter_map(|s| s.ram_gb)
        .reduce(f64::max);
    let vram_gb_peak = world
        .iter()
        .filter_map(|s| s.vram_gb)
        .reduce(f64::max);
    let shared_gb_peak = world
        .iter()
        .filter_map(|s| s.shared_gb)
        .reduce(f64::max);

    let dropped_median = dropped[dropped.len() / 2];
    let bottleneck = if vram_gb_peak.is_some_and(|v| v > 13.8) && shared_gb_peak.is_some_and(|s| s > 4.0) {
        "VRAM_SPILL_PCIE"
    } else if ram_gb_peak.is_some_and(|r| r > 28.5) {
        "RAM_PRESSURE_SWAP"
    } else if gpu_median >= cpu_prep_median * 1.15 && gpu_median > 18.0 {
        "GPU_BOUND"
    } else if copy_ms_median > 12.0 && copy_ms_median >= cpu_prep_median * 0.30 {
        "CPU_COPIES"
    } else if tex_ms_median > 10.0 {
        "TEXTURE_STREAMING"
    } else if cpu_prep_median > 18.0 {
        "CPU_SUBMIT_THREAD"
    } else {
        "BALANCED_OR_PACED"
    };

    let fps_median = percentile(&fps, 0.5);
    let fps_min = fps[0];
    let ms_median = percentile(&ms, 0.5);
    let ms_p99 = percentile(&ms, 0.99);
    // Stability score favors smooth 1% low & min FPS + low frametime jitter + low RAM/VRAM pressure,
    // NOT raw spiky peak FPS!
    let extra_drops = (dropped_median as f64 - 650.0).max(0.0);
    let drop_penalty = (extra_drops * 0.03).min(8.0);
    let spill_penalty = (shared_gb_peak.unwrap_or(0.0) - 9.0).max(0.0) * 1.2;
    let ram_penalty = (ram_gb_peak.unwrap_or(0.0) - 27.5).max(0.0) * 1.0;
    let jitter_penalty = ((ms_p99 - ms_median) / ms_median.max(1.0) - 0.5).max(0.0) * 2.5;
    let stability_score =
        (fps_low_1pct * 0.50 + fps_median * 0.35 + fps_min * 0.15 - drop_penalty - spill_penalty - ram_penalty - jitter_penalty)
            .max(0.0);

    Some(Summary {
        label: label.to_owned(),
        total_samples: samples.len(),
        world_samples: world.len(),
        fps_median,
        fps_avg: fps.iter().sum::<f64>() / fps.len() as f64,
        fps_min,
        fps_max: *fps.last().unwrap(),
        fps_low_1pct,
        fps_p10: percentile(&fps, 0.1),
        ms_median: percentile(&ms, 0.5),
        ms_p95: percentile(&ms, 0.95),
        ms_p99: percentile(&ms, 0.99),
        cpu_prep_median,
        gpu_median,
        copy_ms_median,
        copy_mb_median,
        tex_ms_median,
        tex_mb_median,
        back_ms_median,
        draws_median: draws[draws.len() / 2],
        dropped_median,
        ram_gb_peak,
        vram_gb_peak,
        shared_gb_peak,
        bottleneck,
        stability_score,
    })
}

pub fn format_summary(s: &Summary) -> String {
    let mut out = String::new();
    out.push_str(&format!("=== BENCHMARK: {} ===\n", s.label));
    out.push_str(&format!(
        "Samples         : {} total, {} world\n",
        s.total_samples, s.world_samples
    ));
    out.push_str(&format!(
        "FPS             : median {:.2} | avg {:.2} | 1% low {:.2} | min {:.2} | max {:.2} | p10 {:.2}\n",
        s.fps_median, s.fps_avg, s.fps_low_1pct, s.fps_min, s.fps_max, s.fps_p10
    ));
    out.push_str(&format!(
        "Frame time (ms) : median {:.1} | p95 {:.1} | p99 {:.1}\n",
        s.ms_median, s.ms_p95, s.ms_p99
    ));
    out.push_str(&format!(
        "Pipeline (ms)   : CPU submit {:.1} | GPU busy {:.1} | copies {:.1} ({:.1} MB) | tex {:.1} ({:.1} MB) | back {:.1}\n",
        s.cpu_prep_median,
        s.gpu_median,
        s.copy_ms_median,
        s.copy_mb_median,
        s.tex_ms_median,
        s.tex_mb_median,
        s.back_ms_median
    ));
    out.push_str(&format!(
        "Draws / frame   : {} (dropped {})\n",
        s.draws_median, s.dropped_median
    ));
    out.push_str(&format!(
        "Memory (peak)   : RAM {:.2} GB | VRAM {:.2} GB | Shared {:.2} GB\n",
        s.ram_gb_peak.unwrap_or(0.0),
        s.vram_gb_peak.unwrap_or(0.0),
        s.shared_gb_peak.unwrap_or(0.0)
    ));
    out.push_str(&format!(
        "Bottleneck      : {} | Stability Score: {:.2}\n",
        s.bottleneck, s.stability_score
    ));
    out
}

pub fn run(path: &Path, label: &str, min_draws: u64) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading benchmark file {}", path.display()))?;
    let samples: Vec<Sample> = text.lines().filter_map(parse_log_line).collect();
    let Some(s) = summarize(&samples, label, min_draws) else {
        println!(
            "[{label}] No world samples (draws >= {min_draws}) found in {} (total lines parsed: {})",
            path.display(),
            samples.len()
        );
        return Ok(());
    };
    print!("{}", format_summary(&s));
    Ok(())
}
