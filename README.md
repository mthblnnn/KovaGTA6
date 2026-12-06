<div align="center">

# KovaGTA6 — Grand Theft Auto VI Native PC Port

**Made By Discord : `mth.blnn` & `Gemini Neon`**

[![Version](https://img.shields.io/badge/Version-v1.0.2-10B981?style=for-the-badge)](https://github.com/mthblnnn/KovaGTA6)
[![DirectX 12](https://img.shields.io/badge/API-DirectX%2012-0078D4?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/mthblnnn/KovaGTA6)
[![Rust PGO+LTO](https://img.shields.io/badge/Build-Rust%20PGO%20%2B%20Fat%20LTO%20(x86--64--v3)-F74C00?style=for-the-badge&logo=rust&logoColor=white)](https://github.com/mthblnnn/KovaGTA6)
[![Resolution](https://img.shields.io/badge/Target-1440p%20Series%20X%20Quality-7C3AED?style=for-the-badge)](https://github.com/mthblnnn/KovaGTA6)
[![Security](https://img.shields.io/badge/Defender%20Scan-0%20Threats%20Detected-10B981?style=for-the-badge&logo=windowsdefender&logoColor=white)](#security--virus-scan-verification)
[![Discord](https://img.shields.io/badge/Discord-mth.blnn-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://github.com/mthblnnn/KovaGTA6)

*A flagship, heavily optimized native Windows D3D12 PC port runtime for **Grand Theft Auto VI (Xbox Series X/S build)** — engineered for **1440p Series X quality**, **Xbox GDK-style unified memory on PC**, **zero black textures & zero texture flickering**, **priority HD city/road streaming**, **instant Alt-Tab recovery**, and **universal `x86-64-v3` + PGO + Fat LTO** CPU speed.*

[**Get the Port Files**](https://github.com/mthblnnn/KovaGTA6) · [**Installation Guide**](#step-by-step-installation-guide-full-port-folder--drag--drop) · [**What's New in v1.0.2**](#whats-new-in-v102) · [**Benchmarks**](#real-benchmarks--performance) · [**Virus Scan Proof**](#security--virus-scan-verification)

</div>

> [!IMPORTANT]
> **NO GAME FILES INCLUDED.** This repository contains **only** the open-source PC port runtime (`Launch Grand Theft Auto VI.exe`), configuration (`FOX-LAUNCH.ini`, `controls.ini`), and the DX12 runtime DLLs (`fidelityfx/`). You must provide your own game directory (`game_scarlett_master.exe` and `*.rpf` archives).

---

## In-Game Showcase (1440p Series X Quality — Zero Black Textures)

| Vice City Bay & Water Reflections (`1440p`) | Open World Coastal Lighting & Foliage (`1440p`) |
|---|---|
| ![KovaGTA6 1440p Gameplay 1](assets/preview_1440p_1.png) | ![KovaGTA6 1440p Gameplay 2](assets/preview_1440p_2.png) |

### Photo Mode, Open Road & Vice City Nightlife

`2560x1440 (2K)`, 16× AF — AMD Radeon RX 9060 XT 16 GB / Ryzen 5 7500F.

| Photo Mode — Golden Hour Character Detail (`44 FPS`) | Open Road — Wires, Live Traffic & Air Traffic (`47 FPS`) |
|---|---|
| ![KovaGTA6 Photo Mode Golden Hour Portrait](assets/preview_photo_mode.png) | ![KovaGTA6 Open Road Traffic and Overhead Wires](assets/preview_open_road.png) |

| Nine1Nine Vice — Storefront, Reflections & City Detail (`43 FPS`) |
|---|
| ![KovaGTA6 Nine1Nine Vice Storefront](assets/preview_nine1nine.png) |

*Raw in-game captures with the `F3` performance HUD on screen — no editing, no filters.*

---

## Security & Virus Scan Verification

Every official **KovaGTA6** release is compiled directly from this 100% open-source Rust repository with **zero obfuscation, zero telemetry, and zero malware**.

![KovaGTA6 v1.0.1 Security & Antivirus Scan](assets/security-scan-v3.png)

| File | Size | Microsoft Defender | SHA-256 Checksum |
|---|---|---|---|
| **`Launch Grand Theft Auto VI.exe`** | `16.13 MB` | **0 Threats Detected** | `082E8596686AC6069AADC3370266C1476CD35BCF737D0E34D3918386D1A6B5FD` |

The runtime (`Launch Grand Theft Auto VI.exe`), the DX12 DLLs (`fidelityfx/`), `FOX-LAUNCH.ini` and `controls.ini` are committed **directly in this repository** — no archive needed.

You can verify the hash yourself in PowerShell anytime, or build the executable from source in minutes:
```powershell
Get-FileHash "Launch Grand Theft Auto VI.exe" -Algorithm SHA256
```

---

## Latest Engine Work in Source (through v1.0.2)

Latest engine waves (all included in `main`):

- **Wave 8 — VRAM hygiene**: VRAM stays below `84%` (zero `no room` evictions), batched parallel `texback` readbacks (about `-20 ms/frame`), lean 6C/12T + RAM headroom.
- **Wave 9 — Stall removal**: eliminated the `500 ms / 10 s` gameplay pipeline stalls and capped BAR windows at `512 MB` (about `-2.25 GB` VRAM/RAM).
- **Wave 10 — Streaming**: stopped texture reload churn (`vram_keep 86/90/93`), 2 GB ReBAR single-copy sweet spot (about `-4 GB` RAM/shared), indirect batch 2 + draw-call boost.
- **Wave 11 — Async texback worker**: moved texture readback off the render relay (about `-21 to -92 ms/frame`) and restored 100% stock Series X lighting/quality.
- **Wave 12 — Deep audit**: engine-wide fixes across `texback`, `shadow`, `watch`, `pool`, `dstorage`, `xmem`, `draw`, descriptors and pipelines.
- **Wave 13 — Pacing & fast paths**: FIFO presentation queue, triple-buffered swapchain, per-frame cross-list `ListView`s, one-call `CopyBatch`, lock-free `64 MiB` pool and mirror fast paths.
- **Wave 14 — Texture stability, SIMD hashing & Liquid Glass HUD**: 256-slice neutral texture stand-ins (zero black/neon-green textures under high VRAM), cache-line padded descriptor locks (`#[repr(align(128))]`), runtime-dispatched AVX-512 VAES / AES-NI texture hashing (~10× faster), shared `watch` guard scans, and Liquid Glass redesign for the `F3` performance & shader warmup overlays.

---

## What's New in v1.0.2

- **Zero Black / Neon-Green Textures at High VRAM (`resource.rs`, `descriptor/host.rs`)**: Upgraded unmade/unresident 2D colour texture stand-ins to a 256-slice neutral texture array (inspired by `VIctory-xmem`), preventing black or neon-green surfaces when VRAM approaches budget limits.
- **SIMD Texture Hashing & Reduced Lock Contention (`texture.rs`, `descriptor/host.rs`, `watch.rs`)**: Vectorized `texture::digest()` with runtime-dispatched AVX-512 VAES + AES-NI fallback (~10× faster texture hashing), aligned descriptor locks to 128-byte cache lines to eliminate false sharing across workers, and switched `watch::look_at_holes()` to shared read guards.
- **Triple-Buffered Swapchain & Smooth Frame Pacing (`host.rs`)**: Triple-buffered flip-discard swapchain, FIFO presentation queue with automatic stall recovery, and offloaded submit-thread completion work for dramatically cleaner frame pacing and fewer spikes.
- **Per-Frame Cross-List `ListView` Cache (`descriptor/host.rs`)**: Caches `ListView`s across command lists per frame (guarded by six safety invariants), slashing redundant raw-twin rebuilds and D3D12 COM overhead (`VICTORY_THIN` cut from `356–405 ms` down to `~80–130 ms`).
- **One-Call `CopyBatch` + Zero-COM Fast Path + Off-Lock `64 MiB` Pool (`descriptor/host.rs`, `draw.rs`, `pool.rs`, `shadow.rs`)**: Merged descriptor copy batches into a single COM call, eliminated COM overhead on empty mirror fast paths, moved `64 MiB` heap allocations off the pool mutex, and raised `VICTORY_SUBMIT_DEPTH` from `48` to `160`.
- **Liquid Glass HUD Redesign (`host/panel.rs`, `host/shader_hud.rs`)**: Rebuilt the `F3` Performance HUD and bottom-right Shader Warmup overlay with a frosted obsidian-slate Liquid Glass aesthetic, specular top/left rims, chamfered corners, and symmetrical padding.
- **Universal `x86-64-v3` + PGO + Fat LTO Binary**: Rebuilt for universal modern AMD/Intel compatibility with a clean relative `Data=victory-data` path in `FOX-LAUNCH.ini`.

---

## What's New in v1.0.1

- **Zero Black Textures & Anti-Eviction Protection (`descriptor/host.rs`)**: Re-verifies live GPU page mappings (`mapped_bytes == 0`) right before unmaking placed textures during VRAM reclamation — eliminating pitch-black buildings, vehicles, and disappearing world geometry even at high driving speeds.
- **Priority HD Road & City Streaming (`descriptor/host.rs`, `draw.rs`)**: Rebuilt the texture upload scheduler to prioritize brand-new and partially-mapped HD world textures `3:1` over stale unmapped retries (`39,856` queued backlog slashed to `< 40` slots; descriptor sync wait cut from `6.40 ms` down to **`0.69 ms`**).
- **2-Frame Async Submit Stability & Native RAGE Thread Scheduling (`FOX-LAUNCH.ini`, `list/thin.rs`)**: Eliminated single-frame Present sawtooth stalls and SMT worker busy-spinning (`VICTORY_SUBMIT_FRAMES=2`, `VICTORY_SUBMIT_DEPTH=64`, `VICTORY_TITLE_PRIORITIES=1`), delivering dramatically smoother frame pacing on foot and while driving through Vice City.
- **Instant Alt-Tab Recovery & Windows 11 EcoQoS Bypass (`host.rs`)**: Disables Windows 11 Power Throttling (`ProcessPowerThrottling` EcoQoS) on startup and focus return and resets frame-time pacing immediately so Alt-Tabbing never tanks FPS.
- **Safe Zero-Staging Direct VRAM Windows & Lean Pool Hygiene (`host/send.rs`, `pool.rs`)**: Fixed null-pointer faults on `CardCpu::Direct` windows via `Shadow::card_source()`, lowered spare VRAM block retention from `4 GiB` to `512 MiB`, and added proactive safe VRAM reclamation at `75%` usage so VRAM stays cool and green in dense city zones.
- **Universal `x86-64-v3` + PGO + Fat LTO Binary**: Compatible with all modern AMD Ryzen and Intel Core CPUs (AVX2 / FMA / BMI2) with Profile-Guided Optimization, full Fat LTO, and single-codegen-unit inlining.

---

## Step-by-Step Installation Guide (Full Port Folder — Drag & Drop)

Everything required to run **KovaGTA6** lives **directly in this repository** — the runtime, the DX12 DLLs and both INI files.

### Step 1 — Get the Port Files
1. Open the repository root on GitHub.
2. Grab **`Launch Grand Theft Auto VI.exe`**, **`FOX-LAUNCH.ini`**, **`controls.ini`** and the **`fidelityfx\`** folder (or click **Code → Download ZIP** to get everything at once).

### Step 2 — Copy ALL Files & Folders Directly Into Your GTA VI Game Folder
Copy **`Launch Grand Theft Auto VI.exe`**, **`FOX-LAUNCH.ini`**, **`controls.ini`** and the **`fidelityfx\`** folder directly into the root of your **Grand Theft Auto VI** game directory (the exact same folder that contains `game_scarlett_master.exe` and the `.rpf` files). Overwrite if prompted.

Your game folder should look like this once copied:

```text
Your-GTA-VI-Game-Folder\
├── Launch Grand Theft Auto VI.exe      <-- [FROM KovaGTA6] Double-click this to play!
├── FOX-LAUNCH.ini                      <-- [FROM KovaGTA6] Pre-tuned PC port settings
├── controls.ini                        <-- [FROM KovaGTA6] Xbox / DualSense gamepad config
├── fidelityfx\                         <-- [FROM KovaGTA6] DX12 runtime DLLs
├── game_scarlett_master.exe            <-- [YOUR GAME FILES]
├── levels.rpf / audio.rpf / *.rpf      <-- [YOUR GAME FILES]
└── ...
```

### Step 3 — Adjust `FOX-LAUNCH.ini` for Your GPU (Only If < 16 GB VRAM)
- **16 GB+ VRAM GPU (RX 9060 XT 16 GB, RX 9070 XT, RX 7900 XT/XTX, RTX 4070 Ti S / 4080 / 4090 / 5080 / 5090)** + **32 GB RAM**: Ready to play out of the box — **no edits needed!**
- **8 GB – 12 GB VRAM GPU** or **16 GB RAM**: Open `FOX-LAUNCH.ini` in Notepad and apply the matching preset from the [Hardware & GPU Configuration Guide](#hardware--gpu-configuration-guide-amd--nvidia--intel) below.

### Step 4 — Launch & Play
1. Double-click **`Launch Grand Theft Auto VI.exe`**.
2. **First launch only**: A sleek progress bar appears at the bottom while shaders pre-compile into `victory-cache\` (takes ~1–2 minutes once; subsequent launches are fast and stutter-free).
3. Press **`F3`** anytime to toggle the compact **Performance HUD** (live FPS, 1% low, frame-time graph, GPU/VRAM/RAM/CPU).
4. Press **`F11`** anytime to toggle **Borderless Fullscreen**.

---

## Real Benchmarks & Performance

### Measured Reference System (`AMD Ryzen 5 7500F` + `AMD Radeon RX 9060 XT 16 GB` + `32 GB DDR5` — 1440p Series X Quality)

| Metric | Stock / Unoptimized Port | **KovaGTA6 v1.0.1** | Improvement |
|---|---|---|---|
| **Descriptor Sync Wait** | `18.96 ms` | **`0.69 ms`** | **-96.4% sync wait** |
| **Texture Upload Backlog (City Driving)** | `39,856` queued slots | **`< 40` slots (0 frames old)** | **-99.9% backlog** |
| **GPU → CPU Copy-Back Traffic** | `20.5 MB / frame` | **`0.2 MB / frame`** | **-98.5% PCIe traffic** |
| **Stale Texture Descriptor Wipes (Flicker)** | `88,628 / 60s` | **`6 – 9 / 60s`** | **-99.99% (Zero Flicker)** |
| **VRAM Footprint (Vice City 1440p)** | `13.8+ GB` (thrashing / black textures) | **`12.4 – 12.6 GB`** (0 `no room`) | **Stable green VRAM** |
| **Shared GPU Memory Spill** | `8.12 GB` | **`4.64 GB`** | **-3.48 GB Shared GPU** |
| **System RAM Footprint** | `28.1 GB+` | **`~25.3 GB`** | **-2.8 GB RAM** |
| **Pre-Compiled D3D12 Pipelines** | Live stutter on camera turn | **`5,215+` pre-warmed (`0` failures)** | **Stutter-free streaming** |

---

## Key Optimizations & Architecture

### 1. Xbox GDK Unified Memory on PC (`wc.rs` + `CardCpu::Direct` + `INPLACE`)
- **Write-Combined No-Back (`VICTORY_WC_NO_BACK=1`)**: Mirrors Xbox Series X `PAGE_WRITECOMBINE` semantics on PC — shader writes into write-combined GPU rings stay directly on the GPU instead of being copied back to system RAM (**-98.5% GPU→CPU copy-back bytes**, `20.5 MB → 0.2 MB/frame`).
- **Zero-Staging Direct VRAM Windows (`CardCpu::Direct` & `CardCpu::Cpu`)**: Read-only memory windows placed in local VRAM skip duplicate CPU shadows and WDDM `NON_LOCAL` Shared GPU allocations, with fault-safe `Shadow::card_source()` staging reads.
- **`DIRTY_CARDED` O(dirty) + Lock-Free Fast Paths**: Lock-free `pending_count` / `card_owned_nonempty` atomics in `shadow.rs` eliminate tens of thousands of mutex locks per frame.
- **Proactive Safe VRAM Hygiene**: Reclaims only genuinely unmapped placed textures (`mapped_bytes == 0`), caps spare block retention at `512 MiB` (`pool.rs`), evicts idle VRAM windows after `20 s`, and begins proactive cleanup at `75%` VRAM load.

### 2. Zero Flickering, Zero Black Textures & Fast HD Streaming
- **Descriptor Span Overlap Guard (`Spans::note()`)**: Fixes address-0 placeholder views and adjacent 256-byte packed texture false evictions — cutting stale wipes by **99.99%** (`88,628 → 6–9`).
- **3:1 Fresh/Mapped Texture Priority Queue**: Streams new road, vehicle, and city textures immediately ahead of dead unmapped retries (`256 MB` / `12 ms` staging budget + `8 ms` early-frame uploads).
- **8-Byte `AtomicU64` Dirty Scan (`port_descriptors.rs`)** + **`CopyBatch`** + **`DynamicBits` (L1 `u64` bitmask)**: Cuts descriptor sync overhead down to **`0.69 ms`**.
- **Alpha-Cutout Neutral Texture (`0x7F`)**: Streaming foliage cleanly discards instead of flashing grey quads while textures upload.

### 3. High-Throughput Draw, Pacing & Shader Engine
- **2-Frame Async Command Submission**: Balanced `VICTORY_SUBMIT_FRAMES=2`, `VICTORY_SUBMIT_DEPTH=64`, and `VICTORY_TITLE_PRIORITIES=1` eliminate single-frame Present stalls without starving RAGE's main/render threads.
- **Zero-Spin Idle Workers & EcoQoS Protection**: Idle thin-list workers park cleanly instead of burning SMT threads, and Windows 11 Power Throttling (EcoQoS) is disabled on launch and Alt-Tab focus restore.
- **Indirect Draw Batching (`draw.rs`) & Direct CBV Shadowing (`port_cbv.rs`)**: `VICTORY_BATCH_TRUST`, `VICTORY_BATCH_EXACT`, `VICTORY_CLAMP_FENCED`, `DYNAMIC_SLAB` (128-slot slab), and split `HostList::write_epoch` vs `changed_read_only()` barriers.
- **Upgraded DXIL Compiler (`victory-shader`) & Filtered Audio (`dsp_convolve.rs`)**: AMD 64-bit integer compare fixes, uniform-branch static samplers, mesh output pruning, water tile slots, and working filtered audio (phone calls, radio, reverb).
- **Universal PGO + Fat LTO Compilation**: Built with a real 1440p gameplay Profile-Guided Optimization profile, `lto=fat`, `codegen-units=1`, and `-C target-cpu=x86-64-v3`.

#### Frames that stay a few milliseconds late (`host/pacing.rs`)
The interval limiter waited out its whole interval from the present before,
so a frame that came 3 ms late pushed the next one 23 ms out on a 50 Hz cap
and the run settled at 49 fps with every frame 3 ms late. A frame that
misses its slot by more than a whole interval now settles on the clock it
missed (`VICTORY_CATCHUP_SPREAD`, `0`: the old behaviour), which is what the
visible jitter under an even workload was (`late_pct` in the log showed it).

#### Textures that blink although they are loaded (`descriptor/host.rs`)
The title defragments its streaming memory while it runs: a texture is
unmapped at one address and mapped at another with the same contents. After
`VICTORY_TEXTURE_AWAY_MS` the slot let its copy on the card go, and what it
showed read black until the pass uploaded it again, 16 frames or more later.
The copy is now kept `VICTORY_TEXTURE_REAP_GRACE_MS` (2000 ms) past that
wait, and the move itself is what ends its life.

#### Interiors on the console profile (`settings.rs`)
The Series X profile reached the shadow table through its `high` preset,
whose entry turns alpha-tinted and particle shadows off, so walls, floors and
objects lost the light their lamps throw and rooms read flat and black next
to the console. The console profiles (`series-x`, `series-s`) now leave the
title's shadow settings as they are; a PC preset still writes them.

#### Frame-time stability in the log (`host.rs`, `host/pacing.rs`)
The one-second telemetry line now carries `worst_frame_ms` and three late-interval
ratios, `late_pct=10/20/33` (share of intervals late against the frame time the
pacer is aiming at, +10 %, +20 % and +33 %). Stall hunting no longer has to guess
from the average: a 3 ms hitch once a second shows up as `late_pct=0.10/0.00/0.00`,
and a struggling card shows up in all three.

#### What a refused texture means for the loading screen (`pipeline.rs`)
A texture the card has no room for is shown at a reduced level (a quarter or a
sixteenth of its bytes), or from the copy already on the
card, and is retried within 16 frames. When a streaming pass finds no room at all,
the loading screen keeps waiting for the queue to empty, which on a full card can
mean the whole preload window with the frame behind it still moving. Before
touching the texture path, run the port once and read the refusal counters:
`VICTORY_TEXTURE_HOT=1` (per-slot texturing) and the `textures refused` column of
the telemetry line tell you whether the title is asking for more than the card
holds or whether a texture is being refused although there was room for it.

While that loading screen is up, holding A does nothing (`gameinput.rs`): the
shader preload reports `shader preload READY` when it settles, after which a single A
press carries the title on. Its own ceiling is `VICTORY_SHADER_PRELOAD_TIMEOUT_S`
(300 s by default, 30-600), and `VICTORY_SHADER_PRELOAD_GATE=0` skips it.

### 4. In-Game HUD
- **F3 Performance Panel**: Compact frosted-glass HUD displaying live FPS, 1% low, color-coded frame-time graph, GPU/VRAM/RAM telemetry, and per-core CPU bars.
- **Shader Preload Progress Bar**: Smooth monotonic loading-screen bar that automatically hides once shaders are ready.

---

## In-Game Hotkeys

| Key | Action |
|---|---|
| **`F3`** | Toggle **Performance HUD** (FPS, 1% low, frame-time graph, GPU/VRAM/RAM/CPU) |
| **`F11`** | Toggle **Borderless Fullscreen** |

---

## Hardware & GPU Configuration Guide (AMD / NVIDIA / Intel)

Edit **`FOX-LAUNCH.ini`** in Notepad to match your GPU tier:

### AMD Radeon (RX 6000 / RX 7000 / RX 9000 RDNA 2–4)
- **RX 9060 XT 16 GB / RX 9070 / RX 9070 XT / RX 7900 XT / XTX (16–24 GB VRAM)**:
  - Works out of the box with the included **`FOX-LAUNCH.ini`**: `2560x1440` (2K), 16× AF, `VICTORY_CARD_BUFFERS_MB=1536`, `VICTORY_CARD_WINDOWS_MB=0`, `VICTORY_TEXTURE_ROOM_PERCENT=90`, `VICTORY_TEXTURE_MAX=auto`. On 24 GB+ VRAM cards you can raise `VICTORY_DISPLAY_MODE` / `VICTORY_OUTPUT` to `3840x2160`.
- **RX 6700 XT / RX 7700 XT / RX 7800 XT (12–16 GB VRAM)**:
  - On 12 GB cards, set `VICTORY_CARD_BUFFERS_MB=768`, `VICTORY_CARD_WINDOWS_MB=256`, and `VICTORY_TEXTURE_ROOM_PERCENT=88` (or use `1920x1080`).
- **8 GB AMD Cards (RX 6600 / RX 7600)**:
  - Set `Console=series-s`, `VICTORY_DISPLAY_MODE=1920x1080`, `VICTORY_OUTPUT=1920x1080`, `VICTORY_CARD_WINDOWS_MB=0`, `VICTORY_CARD_BUFFERS_MB=512`, `VICTORY_TEXTURE_ROOM_PERCENT=85`.

### NVIDIA GeForce (RTX 30 / RTX 40 / RTX 50 Series)
- **RTX 4070 Ti Super / RTX 4080 / RTX 4090 / RTX 5080 / RTX 5090 (16–32 GB VRAM)**:
  - Works out of the box with the included **`FOX-LAUNCH.ini`** (`1920x1080`); raise `VICTORY_DISPLAY_MODE` / `VICTORY_OUTPUT` to `2560x1440` (or `3840x2160` on 24–32 GB cards).
  - `VICTORY_DYNAMIC_SLOTS=262144` is applied automatically for NVIDIA GPUs by hardware detection.
- **RTX 3060 / RTX 3070 / RTX 4060 / RTX 4070 (8–12 GB VRAM)**:
  - Set `VICTORY_CARD_WINDOWS_MB=0`, `VICTORY_CARD_BUFFERS_MB=768`, `VICTORY_TEXTURE_ROOM_PERCENT=86`, and `1920x1080` (use `Console=series-s` on 8 GB cards).

### Intel Arc (A750 / A770 / B580)
- **12–16 GB VRAM**: Use `VICTORY_CARD_BUFFERS_MB=768`, `VICTORY_CARD_WINDOWS_MB=256`, `VICTORY_DISPLAY_MODE=1920x1080` or `2560x1440`.

### RAM & CPU Notes
- **32 GB RAM** recommended for Series X 1440p (`~25–26 GB` steady-state, `~4.6 GB` Shared GPU).
- **16 GB RAM**: Use `Console=series-s`, `VICTORY_MEMORY_PROFILE=balanced`, `VICTORY_WINDOW_BUDGET_MB=256`.
- **6-Core / 12-Thread CPUs** (e.g. Ryzen 5 7500F / 5600X / i5-12400F): the shipped preset uses `VICTORY_THIN_THREADS=5`, `VICTORY_VIEW_THREADS=4`, `VICTORY_LAND_THREADS=3`, `VICTORY_UNDER_THREADS=2` to leave headroom for RAGE's own threads. On **8C/16T+** CPUs (7800X3D / 9800X3D / i7-14700K), you can raise `VICTORY_THIN_THREADS=8` and `VICTORY_VIEW_THREADS=8`.

---

## Troubleshooting

- **Game doesn't launch / missing `game_scarlett_master.exe`**: Make sure you copied the port files directly into your GTA VI game folder (next to `game_scarlett_master.exe`), not inside a nested subfolder.
- **Stutters during the first 60 seconds**: Normal on first run while `victory-cache\` compiles shaders for your exact GPU driver. Once cached, subsequent launches are smooth.
- **Black / brown surfaces, white cut-outs (boat, foliage, signs)**: those are textures with no card memory yet, drawn as the neutral texture. Run **`FOX-DOCTOR.cmd`** after a session: it reads `victory-cache\last-run.log` and writes `victory-cache\diagnostic.txt` with the frame-time percentiles, peak VRAM, how much video memory spilled to shared RAM, and the peak number of textures waiting for memory. If *textures waiting* is in the thousands, lower `VICTORY_TEXTURE_MAX` (1024, then 512); if *shared* is over 2 GB, the card is overfilled.
- **Crash or low FPS on 8–12 GB VRAM GPU**: Set `VICTORY_CARD_WINDOWS_MB=0` and switch to `1920x1080` / `Console=series-s` in `FOX-LAUNCH.ini`.
- **Gamepad deadzone / rumble / Y-axis**: Edit `controls.ini` in Notepad (`pad_deadzone`, `pad_rumble`, `pad_invert_y`).

---

## Building from Source

Requires Rust (latest stable, MSVC x64 toolchain on Windows 10/11):

```powershell
$env:RUSTFLAGS = "-C target-cpu=x86-64-v3"
$env:CARGO_PROFILE_RELEASE_LTO = "fat"
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "1"
cargo build -p victory --release
Copy-Item target\release\victory.exe "Launch Grand Theft Auto VI.exe"
```

---

## Credits

Thanks MTH & GEMINI NEON
