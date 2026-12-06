//! PC hardware detection and automatic AMD / NVIDIA / Intel optimization.
//!
//! Detects the best discrete GPU (VendorId, DeviceId, RDNA2/3/4 vs NVIDIA RTX
//! vs Intel Arc, dedicated VRAM, shared RAM), CPU topology, and physical RAM,
//! then activates the optimal Renderer Ports (1/2/5/6/7), memory residency,
//! FidelityFX FSR 4.1.2 DLL path, and VRAM/RAM-safe budgets.
//!
//! Every knob uses `set_if_missing` so any explicit setting in `FOX-LAUNCH.ini`
//! or the process environment always wins.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Other(u32),
}

impl GpuVendor {
    pub fn from_pci_id(id: u32) -> Self {
        match id {
            0x1002 | 0x1022 => Self::Amd,
            0x10DE => Self::Nvidia,
            0x8086 => Self::Intel,
            other => Self::Other(other),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Amd => "AMD",
            Self::Nvidia => "NVIDIA",
            Self::Intel => "Intel",
            Self::Other(_) => "Other",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Hardware {
    pub logical_cores: usize,
    pub ram_total_mb: u64,
    pub ram_available_mb: u64,
    pub vram_mb: u64,
    pub shared_mb: u64,
    pub vendor: GpuVendor,
    pub vendor_id: u32,
    pub device_id: u32,
    pub gpu: String,
    pub is_rdna4: bool,
}

const MIB: u64 = 1 << 20;

fn physical_ram() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    Some((status.ullTotalPhys / MIB, status.ullAvailPhys / MIB))
}

fn best_adapter() -> Option<(String, GpuVendor, u32, u32, u64, u64)> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory4,
    };
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut best: Option<(String, GpuVendor, u32, u32, u64, u64)> = None;
    for index in 0..16u32 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let name = String::from_utf16_lossy(&desc.Description)
            .trim_end_matches('\0')
            .to_owned();
        let vram_mb = desc.DedicatedVideoMemory as u64 / MIB;
        let shared_mb = desc.SharedSystemMemory as u64 / MIB;
        let vendor = GpuVendor::from_pci_id(desc.VendorId);
        let replace = match &best {
            None => true,
            Some((_, _, _, _, prev_vram, _)) => vram_mb > *prev_vram,
        };
        if replace {
            best = Some((name, vendor, desc.VendorId, desc.DeviceId, vram_mb, shared_mb));
        }
    }
    best
}

fn detect_rdna4(vendor: GpuVendor, device_id: u32, name: &str) -> bool {
    if vendor != GpuVendor::Amd {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    (0x7550..=0x75FF).contains(&device_id)
        || upper.contains("9060")
        || upper.contains("9070")
        || upper.contains("9080")
        || upper.contains("9090")
}

pub fn detect() -> Option<Hardware> {
    let (ram_total_mb, ram_available_mb) = physical_ram()?;
    let (gpu, vendor, vendor_id, device_id, vram_mb, shared_mb) = best_adapter()
        .unwrap_or_else(|| ("unknown".into(), GpuVendor::Other(0), 0, 0, 0, 0));
    let is_rdna4 = detect_rdna4(vendor, device_id, &gpu);
    Some(Hardware {
        logical_cores: std::thread::available_parallelism().map_or(4, |n| n.get()),
        ram_total_mb,
        ram_available_mb,
        vram_mb,
        shared_mb,
        vendor,
        vendor_id,
        device_id,
        gpu,
        is_rdna4,
    })
}

fn clamp(v: u64, lo: u64, hi: u64) -> u64 {
    v.clamp(lo, hi.max(lo))
}

fn set_if_missing(key: &str, val: &str) {
    if std::env::var_os(key).is_none() {
        unsafe { std::env::set_var(key, val) };
    }
}

fn set_u64_if_missing(key: &str, val: u64) {
    set_if_missing(key, &val.to_string());
}

pub fn apply(hw: &Hardware) {
    static DONE: OnceLock<()> = OnceLock::new();
    if DONE.set(()).is_err() {
        return;
    }

    // 1. Title visible memory budgets scaled to physical PC RAM & VRAM so we
    //    avoid 54 GB commit thrashing & 11 GB PCIe shared-VRAM spills!
    let gpu_optimal_mb = if hw.vram_mb >= 20_000 {
        10_240
    } else if hw.vram_mb >= 14_000 {
        9_216
    } else if hw.vram_mb >= 10_000 {
        7_168
    } else {
        5_120
    };
    let standard_mb = clamp(hw.ram_available_mb / 4, 2_560, 3_584);
    // Explicit, bounded title-pool overrides for constrained RAM machines.
    // Host mirror budgets alone do not change the title's own streaming pools.
    let pool = |key: &str, fallback: u64, min: u64, max: u64| std::env::var(key)
        .ok().and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(fallback, |v| v.clamp(min,max));
    let gpu_optimal_mb = pool("VICTORY_TITLE_GPU_MB", gpu_optimal_mb, 4096, gpu_optimal_mb);
    let standard_mb = pool("VICTORY_TITLE_STANDARD_MB", standard_mb, 2048, 3584);
    victory_gpu::console::set_title_memory(
        (gpu_optimal_mb * MIB) as usize,
        (standard_mb * MIB) as usize,
    );

    // 2. Native PC Renderer Ports (1, 2, 5, 6, 7) — bypasses Xbox shared-memory
    //    emulation overhead (zero-copy constants, patched descriptor writes,
    //    raw-byte CBVs, shared guard locks, 64-sharded journal).
    set_if_missing("VICTORY_PORT_CONSTANTS", "1");
    set_if_missing("VICTORY_PORT_DESCRIPTORS", "1");
    set_if_missing("VICTORY_PORT_CBV", "1");
    set_if_missing("VICTORY_PORT_GUARD", "1");
    set_if_missing("VICTORY_PORT_JOURNAL", "1");

    // 3. CoolFox Memory Residency & Fallback Heaps — keep world textures resident
    //    in 16 GB VRAM (NEVER evict after 5s with TEXTURE_KEEP=0, which caused
    //    black city textures + infinite re-upload thrash!) while protecting RAM
    //    cleanly via async `victory-reaper`.
    set_if_missing("VICTORY_RESIDENCY", "1");
    set_if_missing("VICTORY_FALLBACK_HEAPS", "1");
    set_if_missing("VICTORY_SWEEP_PER_HEAP", "1");
    set_if_missing("VICTORY_SWEEP", "1");
    if hw.ram_total_mb < 24_000 {
        set_if_missing("VICTORY_RESIDENCY_LIMITED", "1");
    }

    // 4. Balanced PC threading — avoid over-subscribing 6C/12T CPUs (30 threads
    //    fighting 6 cores pinned CPU at 98% and pushed submit to 46 ms!).
    let cores = hw.logical_cores as u64;
    let thin_threads = clamp(
        if cores <= 8 {
            cores.saturating_sub(2).max(2)
        } else if cores <= 12 {
            6
        } else {
            (cores / 2).min(10)
        },
        2,
        10,
    );
    let pipeline_workers = clamp(cores / 2, 2, 10);

    set_if_missing("VICTORY_THIN", "1");
    set_u64_if_missing("VICTORY_THIN_THREADS", thin_threads);
    set_u64_if_missing("VICTORY_PIPELINE_WORKERS", pipeline_workers);
    if cores >= 16 {
        set_if_missing("VICTORY_LANE_CORE", "1");
    } else {
        set_if_missing("VICTORY_LANE_CORE", "0");
    }
    set_if_missing("VICTORY_LAND_SKIP", "1");
    set_if_missing("VICTORY_SYNC_FINE", "1");
    // 4 ms background descriptor sync + 4 view workers avoids 6C/12T thrashing
    // while keeping `heaps_synced` wait minimal (~4.6 ms).
    set_if_missing("VICTORY_HEAP_SYNC_EARLY", "4");
    set_u64_if_missing("VICTORY_VIEW_THREADS", clamp(cores / 3, 2, 6));
    set_u64_if_missing("VICTORY_LAND_THREADS", clamp(cores / 4, 3, 4));
    set_u64_if_missing("VICTORY_UNDER_THREADS", clamp(cores / 3, 2, 6));
    set_if_missing("VICTORY_JOIN_PARTS", "8");
    set_if_missing("VICTORY_JOIN_COPIES", "1");
    set_if_missing("VICTORY_UPLOAD_AHEAD", "1");
    set_if_missing("VICTORY_TEXTURE_NO_WAIT", "1");
    set_if_missing("VICTORY_RELAY", "2");
    set_if_missing("VICTORY_RELAY_COPY", "1");
    set_if_missing("VICTORY_UP_QUEUE", "1");
    set_if_missing("VICTORY_JOIN_BARRIERS", "1");
    set_if_missing("VICTORY_WIDE_SPIN", "0");
    set_if_missing("VICTORY_PORT_DESCRIPTORS_CHECK", "4");
    set_if_missing("VICTORY_PORT_DESCRIPTORS_EVERY", "16");
    set_if_missing("VICTORY_WIDE_BACK", "1");
    set_if_missing("VICTORY_CARD_REHASH_RUNS", "1");
    set_if_missing("VICTORY_INDIRECT_WINDOW", "1");
    set_if_missing("VICTORY_INDIRECT_BATCH", "2");
    set_if_missing("VICTORY_CARD_STEPS", "2");
    set_if_missing("VICTORY_MAP_THREADS", "1");
    set_if_missing("VICTORY_TITLE_PRIORITIES", "0");
    set_if_missing("VICTORY_CARD_AWAKE", "1");
    set_if_missing("VICTORY_SHOW_AFTER", "1");
    set_if_missing("VICTORY_WINDOW_KB", "256");
    set_if_missing("VICTORY_WINDOW_TAILS", "1");
    set_if_missing("VICTORY_KEEP_FREED", "0");
    set_if_missing("VICTORY_WAIT_RESIDENT", "0");
    set_if_missing("VICTORY_INPLACE", "1");
    set_if_missing("VICTORY_INPLACE_MB", "1024");
    set_if_missing("VICTORY_SUBMIT_FRAMES", "3");
    set_if_missing("VICTORY_FRAME_INTERVAL_MS", "16.667");

    // 5. Fast city texture streaming + high GDDR6 VRAM utilization (no black
    //    pop-in textures!) while keeping 32 GB PC RAM well below pagefile swap.
    let (card_buffers_mb, mem_card_mb, tex_stage_mb, tex_room_pct, targets_room_mb) =
        if hw.vram_mb >= 20_000 {
            (2048, 512, 256, 94, 0)
        } else if hw.vram_mb >= 14_000 {
            (1280, 128, 192, 92, 0)
        } else if hw.vram_mb >= 10_000 {
            (768, 128, 160, 90, 0)
        } else {
            (512, 128, 96, 86, 1024)
        };
    set_u64_if_missing("VICTORY_CARD_BUFFERS_MB", card_buffers_mb);
    set_if_missing("VICTORY_CARD_BUFFERS_MIN_KB", "256");
    set_u64_if_missing("VICTORY_MEMORY_CARD_MB", mem_card_mb);
    set_u64_if_missing("VICTORY_TEXTURE_MAX", 0);
    set_u64_if_missing("VICTORY_TEXTURE_STAGE_MB", tex_stage_mb);
    // Smooth city/driving texture streaming (192 MB / 10 ms / 14 ms catchup, uncapped Series X resolution).
    set_if_missing("VICTORY_TEXTURE_STAGE_MS", "10");
    set_if_missing("VICTORY_TEXTURE_CATCHUP", "1");
    set_u64_if_missing("VICTORY_TEXTURE_ROOM_PERCENT", tex_room_pct);
    set_if_missing("VICTORY_CARD_ROOM_FOR_BUFFERS", "0");
    set_u64_if_missing("VICTORY_CARD_ROOM_FOR_TARGETS_MB", targets_room_mb);
    // Always record newly encountered shaders/pipelines & pre-compile on 60 FPS loading screen.
    set_if_missing("VICTORY_PIPELINE_BOOK", "1");
    set_if_missing("VICTORY_SHADER_PRELOAD_GATE", "1");

    // 6. Auto-locate PC FidelityFX FSR 4.1.2 DLL folder next to executable.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let ffx = dir.join("fidelityfx");
        if ffx.join("amd_fidelityfx_upscaler_dx12.dll").exists() {
            set_if_missing("VICTORY_FIDELITYFX_DIR", &ffx.to_string_lossy());
        }
    }

    // 7. Vendor-specific AMD RDNA2/3/4 vs NVIDIA vs Intel settings (PR #327:
    //    keep DRED off in release builds to avoid GPU breadcrumb overhead).
    match hw.vendor {
        GpuVendor::Amd => {
            set_if_missing("VICTORY_D3D12_DRED", "off");
            if hw.is_rdna4 {
                // RX 9060 XT / RX 9070 XT (RDNA 4) — PR #324 fixed the 29 compute pipelines.
                set_if_missing("VICTORY_SKIP_PIPELINES", "39f0e9aeb156a61c,f16876929fa64f9f");
            }
        }
        GpuVendor::Nvidia => {
            // NVIDIA view heaps are capped at 1,000,000 descriptors and prefer
            // standard DRED / wave32 RT lowering.
            set_if_missing("VICTORY_D3D12_DRED", "off");
            set_if_missing("VICTORY_DYNAMIC_SLOTS", "262144");
        }
        GpuVendor::Intel | GpuVendor::Other(_) => {
            set_if_missing("VICTORY_D3D12_DRED", "off");
        }
    }

    // 8. Lighting defaults: crisp non-abusive GI + contact shadows + fast
    //    120ms camera/room settling + zero pitch-black alleys/interiors.
    set_if_missing("VICTORY_AMBIENT", "1.0");
    set_if_missing("VICTORY_AMBIENT_SETTLE", "120,2.2,1.5");
    set_if_missing("VICTORY_AMBIENT_AIR", "1.25");
    set_if_missing("VICTORY_AMBIENT_SHADE", "0.95,0.65");
    // Enable smooth DX12 presentation pipeline automatically when FidelityFX runtime is present.
    if std::env::var_os("VICTORY_FIDELITYFX_DIR").is_some() {
        set_if_missing("VICTORY_FSR_FRAMEGEN", "1");
        set_if_missing("VICTORY_FRAME_GEN", "1");
        set_if_missing("VICTORY_FRAME_GEN_MULTIPLIER", "2");
        set_if_missing("VICTORY_FG_LATE_WINDOW", "1");
    }
}

pub fn summary(hw: &Hardware) -> String {
    let arch = if hw.is_rdna4 { " [RDNA4 / FSR4 Ready]" } else { "" };
    format!(
        "GPU: {} ({}, PCI {:04X}:{:04X}{arch}, {} MiB VRAM, {} MiB shared) | CPU: {} threads | RAM: {} / {} MiB free",
        hw.gpu,
        hw.vendor.name(),
        hw.vendor_id,
        hw.device_id,
        hw.vram_mb,
        hw.shared_mb,
        hw.logical_cores,
        hw.ram_available_mb,
        hw.ram_total_mb
    )
}

pub fn auto() {
    if std::env::var_os("VICTORY_AUTO_CONFIG").is_some_and(|v| v == "0") {
        return;
    }
    if let Some(hw) = detect() {
        apply(&hw);
        tracing::info!("{}", summary(&hw));
    }
}
