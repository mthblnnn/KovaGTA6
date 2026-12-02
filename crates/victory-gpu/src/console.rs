//! Which console the title runs on. Titles pick settings (resolution,
//! memory budgets) by it, so the user chooses; Series X unless told.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const GIB: usize = 1 << 30;

static OVERRIDE_GPU_OPT: AtomicUsize = AtomicUsize::new(0);
static OVERRIDE_STANDARD: AtomicUsize = AtomicUsize::new(0);

/// Override the console's reported title memory pools (in bytes) from PC
/// hardware auto-configuration so 16-32 GB PCs stay within physical RAM/VRAM.
pub fn set_title_memory(gpu_optimal: usize, standard: usize) {
    OVERRIDE_GPU_OPT.store(gpu_optimal, Ordering::Relaxed);
    OVERRIDE_STANDARD.store(standard, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Console {
    #[default]
    SeriesX,
    SeriesS,
}

impl Console {
    /// Title memory in bytes: (GPU-optimal, standard). Series X in the
    /// advanced configuration; Series S has one range, counted as standard
    /// (7,776 MiB, the published console-mode figure).
    pub fn title_memory(self) -> (usize, usize) {
        let gpu_opt = OVERRIDE_GPU_OPT.load(Ordering::Relaxed);
        let std_mem = OVERRIDE_STANDARD.load(Ordering::Relaxed);
        if gpu_opt > 0 || std_mem > 0 {
            return match self {
                Console::SeriesX => (gpu_opt, std_mem),
                Console::SeriesS => (0, (gpu_opt + std_mem).min(7_776 << 20)),
            };
        }
        match self {
            Console::SeriesX => (10 * GIB, 7 * GIB / 2),
            Console::SeriesS => (0, 7_776 << 20),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Console::SeriesX => "Xbox Series X",
            Console::SeriesS => "Xbox Series S",
        }
    }
}

static SERIES_S: AtomicBool = AtomicBool::new(false);

/// Set before the title starts.
pub fn set(console: Console) {
    SERIES_S.store(console == Console::SeriesS, Ordering::Relaxed);
}

pub fn current() -> Console {
    if SERIES_S.load(Ordering::Relaxed) {
        Console::SeriesS
    } else {
        Console::SeriesX
    }
}
