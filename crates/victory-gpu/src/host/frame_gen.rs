//! Motion-estimated, paced frame extrapolation. Real frames take priority.
//! Image-only optical flow cannot reconstruct hidden surfaces or replace engine motion vectors.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

use super::{Host, HostList, transition};

pub(crate) fn on() -> bool { victory_core::settings::frame_generation() && !crate::framegen::asked() }
static ACTIVE_NOW: AtomicBool = AtomicBool::new(false);
pub(super) fn active() -> bool { on() && ACTIVE_NOW.load(Ordering::Relaxed) }

pub(super) fn output_fps_limit() -> u32 {
    static CAP: LazyLock<u32> = LazyLock::new(|| std::env::var("VICTORY_PRESENT_FPS_MAX")
        .ok().and_then(|v| v.parse::<u32>().ok()).map_or(60, |v| if v == 0 { 0 } else { v.clamp(15,240) }));
    *CAP
}

/// Only needed when a preceding generated present would violate the output
/// cap. This does not add another fixed wait to each native frame.
pub(super) fn wait_real_present(last: Instant) {
    let cap = output_fps_limit();
    if !on() || cap == 0 { return; }
    let deadline = last + Duration::from_secs_f64(1.0 / f64::from(cap));
    let delay = deadline.saturating_duration_since(Instant::now());
    if delay > Duration::from_millis(1) { std::thread::sleep(delay.saturating_sub(Duration::from_micros(250))); }
    while Instant::now() < deadline { std::thread::yield_now(); }
}

fn slot_delay(period: Duration, multiplier: u32, step: u32, cap: u32) -> Option<Duration> {
    let nominal = period.mul_f64(f64::from(step) / f64::from(multiplier));
    let delay = if cap == 0 { nominal } else {
        nominal.max(Duration::from_secs_f64(f64::from(step) / f64::from(cap)))
    };
    (delay < period).then_some(delay)
}

/// A small scheduler delay need not lose a midpoint when the next native
/// frame is still far away. Late recovery always reserves a full output
/// interval plus GPU submission headroom before the predicted native frame.
fn timely(period: Duration, delay: Duration, elapsed: Duration, cap: u32, adaptive: bool) -> bool {
    let late = elapsed.saturating_sub(delay);
    if late <= Duration::from_millis(3) { return true; }
    if !adaptive { return false; }
    let tolerance = period.mul_f64(0.15).min(Duration::from_millis(8));
    let spacing = if cap == 0 { Duration::ZERO } else { Duration::from_secs_f64(1.0 / f64::from(cap)) };
    late <= tolerance && period.saturating_sub(elapsed) >= spacing + Duration::from_millis(3)
}

fn adaptive_window() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_FG_LATE_WINDOW").is_ok_and(|v| v == "1"))
}

const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0, numDescriptors=1), SRV(t2, numDescriptors=1), UAV(u1, numDescriptors=1)), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_LINEAR, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, addressW=TEXTURE_ADDRESS_CLAMP)"

cbuffer Params : register(b0) {
    uint width;
    uint height;
    uint grid_w;
    uint grid_h;
    uint cur_idx;
    uint prev_idx;
    float step_scale;
    float max_motion;
};

Texture2D<float4> frames[2] : register(t0);
RWTexture2D<float4> motion_uav : register(u0);
Texture2D<float4> motion_srv : register(t2);
RWTexture2D<float4> synth_uav : register(u1);
SamplerState lin : register(s0);

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float sample_luma(uint idx, float2 uv) {
    float3 c = (idx == 0) ? frames[0].SampleLevel(lin, uv, 0).rgb : frames[1].SampleLevel(lin, uv, 0).rgb;
    return dot(c, LUMA);
}

float4 sample_color(uint idx, float2 uv) {
    return (idx == 0) ? frames[0].SampleLevel(lin, uv, 0) : frames[1].SampleLevel(lin, uv, 0);
}

#ifdef MOTION
// 32x32 block matching via 4-stage coarse-to-fine diamond search (covers up to
// +/-80 px camera pan at 4K so fast turns smoothly interpolate instead of falling back).
float block_sad(float2 base_px, float2 mv_px, float2 inv_size, float current_luma[9]) {
    float sad = 0.0;
    [unroll]
    for (int y = 0; y < 3; y++) {
        [unroll]
        for (int x = 0; x < 3; x++) {
            float2 p = base_px + float2(x * 10.0 + 6.0, y * 10.0 + 6.0);
            float lc = current_luma[y * 3 + x];
            float lp = sample_luma(prev_idx, (p - mv_px) * inv_size);
            sad += abs(lc - lp);
        }
    }
    return sad;
}

[RootSignature(RS)]
[numthreads(8, 8, 1)]
void motion_est(uint3 id : SV_DispatchThreadID) {
    if (id.x >= grid_w || id.y >= grid_h) return;
    float2 inv_size = rcp(float2(width, height));
    float2 base_px = float2(id.xy) * 32.0;

    // Every search candidate compares the same nine current pixels. Load
    // those once, rather than asking for them again at every diamond step.
    float current_luma[9];
    [unroll]
    for (int y = 0; y < 3; y++) {
        [unroll]
        for (int x = 0; x < 3; x++) {
            float2 p = base_px + float2(x * 10.0 + 6.0, y * 10.0 + 6.0);
            current_luma[y * 3 + x] = sample_luma(cur_idx, p * inv_size);
        }
    }
    float zero_sad = block_sad(base_px, float2(0.0, 0.0), inv_size, current_luma);
    // Static surface, stationary camera, or HUD element -> zero motion immediately.
    if (zero_sad < 0.035) {
        motion_uav[id.xy] = float4(0.0, 0.0, 0.0, zero_sad);
        return;
    }

    float2 best_mv = float2(0.0, 0.0);
    float best_sad = zero_sad;
    static const float2 DIRS[4] = {
        float2(1.0, 0.0), float2(-1.0, 0.0), float2(0.0, 1.0), float2(0.0, -1.0)
    };

    // 4-stage resolution-scaled diamond search (e.g. 48 -> 16 -> 5 -> 1 px at 4K).
    float s0 = max(16.0, max_motion * 0.55);
    float s1 = max(6.0, max_motion * 0.20);
    float s2 = max(2.0, max_motion * 0.06);
    float steps[4] = { s0, s1, s2, 1.0 };
    [unroll]
    for (int s = 0; s < 4; s++) {
        float step_px = steps[s];
        float2 center = best_mv;
        [unroll]
        for (int d = 0; d < 4; d++) {
            float2 cand = clamp(center + DIRS[d] * step_px, -max_motion, max_motion);
            float score = block_sad(base_px, cand, inv_size, current_luma) + 0.0008 * length(cand);
            if (score < best_sad) {
                best_sad = score;
                best_mv = cand;
            }
        }
    }

    float gain = saturate((zero_sad - best_sad) * rcp(max(zero_sad, 0.03)));
    float cut_guard = saturate(1.0 - best_sad * 0.45);
    float conf = saturate(gain * cut_guard * 1.25);
    motion_uav[id.xy] = float4(best_mv.x, best_mv.y, conf, best_sad);
}
#endif

#ifdef SYNTH
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void synthesize(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    float2 inv_size = rcp(float2(width, height));
    float2 uv = (float2(id.xy) + 0.5) * inv_size;

    float4 cur_col = sample_color(cur_idx, uv);
    float4 prev_col = sample_color(prev_idx, uv);

    // Protect static HUD/UI pixels (cash, prompts, minimap) and skip work on static pixels.
    float static_diff = abs(dot(cur_col.rgb - prev_col.rgb, LUMA));
    if (static_diff < 0.008) {
        synth_uav[id.xy] = cur_col;
        return;
    }

    // Smooth coherent flow, reject boundaries where neighbouring blocks disagree.
    float2 gstep = rcp(float2(grid_w, grid_h));
    float4 m0 = motion_srv.SampleLevel(lin, uv, 0);
    float4 m1 = motion_srv.SampleLevel(lin, uv + float2( gstep.x, 0.0), 0);
    float4 m2 = motion_srv.SampleLevel(lin, uv + float2(-gstep.x, 0.0), 0);
    float4 m3 = motion_srv.SampleLevel(lin, uv + float2(0.0,  gstep.y), 0);
    float4 m4 = motion_srv.SampleLevel(lin, uv + float2(0.0, -gstep.y), 0);
    float w0 = m0.z * 2.0 + 1e-4;
    float w1 = m1.z + 1e-4, w2 = m2.z + 1e-4, w3 = m3.z + 1e-4, w4 = m4.z + 1e-4;
    float wsum = w0 + w1 + w2 + w3 + w4;
    float2 mv = (m0.xy * w0 + m1.xy * w1 + m2.xy * w2 + m3.xy * w3 + m4.xy * w4) / wsum;
    float conf = max(m0.z, (m1.z + m2.z + m3.z + m4.z) * 0.25);
    float disagreement = max(max(length(m0.xy - m1.xy), length(m0.xy - m2.xy)),
                             max(length(m0.xy - m3.xy), length(m0.xy - m4.xy)));
    conf *= 1.0 - smoothstep(4.0, 18.0, disagreement);
    if (conf < 0.04) {
        synth_uav[id.xy] = cur_col;
        return;
    }

    float2 mv_uv = mv * step_scale * inv_size;

    // Forward extrapolation from the most recent completed real frame.
    float4 warped_cur = sample_color(cur_idx, uv - mv_uv);
    // Temporal consistency check against prev_frame along the same trajectory.
    float4 warped_prev = sample_color(prev_idx, uv - mv * (1.0 + step_scale) * inv_size);
    float err = length(warped_cur.rgb - warped_prev.rgb);

    // High confidence + consistent motion -> full warped half-step; disocclusion -> smooth blend.
    // Keep fine foliage and silhouettes inside the current local colour bounds.
    // Large rejected warps fall back to the real image instead of painting streaks.
    float3 c1 = sample_color(cur_idx, uv + float2(inv_size.x, 0)).rgb;
    float3 c2 = sample_color(cur_idx, uv - float2(inv_size.x, 0)).rgb;
    float3 c3 = sample_color(cur_idx, uv + float2(0, inv_size.y)).rgb;
    float3 c4 = sample_color(cur_idx, uv - float2(0, inv_size.y)).rgb;
    float3 lo = min(cur_col.rgb, min(min(c1, c2), min(c3, c4))) - 0.03;
    float3 hi = max(cur_col.rgb, max(max(c1, c2), max(c3, c4))) + 0.03;
    float3 bounded = clamp(warped_cur.rgb, lo, hi);
    float clipped = length(warped_cur.rgb - bounded);
    float weight = conf * (1.0 - smoothstep(0.08, 0.48, err))
        * (1.0 - smoothstep(0.04, 0.25, clipped)) * smoothstep(0.008, 0.025, static_diff);
    float3 final_rgb = lerp(cur_col.rgb, bounded, saturate(weight));
    synth_uav[id.xy] = float4(final_rgb, cur_col.a);
}
#endif
"#;

struct Pipelines {
    root: ID3D12RootSignature,
    motion: ID3D12PipelineState,
    synth: ID3D12PipelineState,
}

// SAFETY: D3D12 root signatures and PSOs are free-threaded.
unsafe impl Send for Pipelines {}
unsafe impl Sync for Pipelines {}

fn compile_pipelines(device: &ID3D12Device) -> windows::core::Result<Pipelines> {
    let mut root: Option<ID3D12RootSignature> = None;
    let mut make = |define: &str, entry| -> windows::core::Result<ID3D12PipelineState> {
        let code = super::compile(&format!("#define {define}\n{SOURCE}"), entry, s!("cs_5_1"))?;
        // SAFETY: root signature embedded in HLSL; valid compiled bytecode.
        unsafe {
            if root.is_none() {
                root = Some(device.CreateRootSignature(0, &code)?);
            }
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            };
            device.CreateComputePipelineState(&desc)
        }
    };
    let motion = make("MOTION", s!("motion_est"))?;
    let synth = make("SYNTH", s!("synthesize"))?;
    Ok(Pipelines {
        root: root.ok_or_else(windows::core::Error::empty)?,
        motion,
        synth,
    })
}

fn pipelines(device: &ID3D12Device) -> Option<&'static Pipelines> {
    static PSO: OnceLock<Option<Pipelines>> = OnceLock::new();
    PSO.get_or_init(|| {
        compile_pipelines(device)
            .inspect_err(|e| tracing::warn!(error = %e, "framegen shaders failed to compile"))
            .ok()
    })
    .as_ref()
}

fn supported_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R16G16B16A16_FLOAT
    )
}

fn make_tex2d(
    device: &ID3D12Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    flags: D3D12_RESOURCE_FLAGS,
) -> windows::core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: flags,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: valid texture creation parameters.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut out,
        )?;
    }
    out.ok_or_else(windows::core::Error::empty)
}

/// GPU state owned by `Presenter` for optical-flow frame synthesis.
pub(super) struct State {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    grid_w: u32,
    grid_h: u32,
    frames: [ID3D12Resource; 2],
    motion: ID3D12Resource,
    synth: ID3D12Resource,
    heap: ID3D12DescriptorHeap,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_val: u64,
    capture_fence: ID3D12Fence,
    capture_signaled: u64,
    cur: usize,
    captured: u64,
    last_real: Instant,
    pub(super) smoothed_ms: f64,
    failed: bool,
}

// SAFETY: accessed only while holding `Host::presenter` lock.
unsafe impl Send for State {}

impl State {
    pub(super) fn new(device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT) -> Option<Self> {
        if !supported_format(format) || width < 64 || height < 64 {
            return None;
        }
        pipelines(device)?;
        let grid_w = width.div_ceil(32);
        let grid_h = height.div_ceil(32);
        let f0 = make_tex2d(device, width, height, format, D3D12_RESOURCE_FLAG_NONE).ok()?;
        let f1 = make_tex2d(device, width, height, format, D3D12_RESOURCE_FLAG_NONE).ok()?;
        let motion = make_tex2d(
            device,
            grid_w,
            grid_h,
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
        .ok()?;
        let synth = make_tex2d(
            device,
            width,
            height,
            format,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
        .ok()?;

        // SAFETY: creating a 5-slot shader-visible descriptor heap and filling all 5 slots.
        let (heap, allocator, list, fence) = unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 5,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .ok()?;
            let stride = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let base = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let handle = |slot: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: base + slot * stride };

            let mut srv_color = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                ..Default::default()
            };
            srv_color.Anonymous.Texture2D.MipLevels = 1;
            device.CreateShaderResourceView(&f0, Some(&srv_color), handle(0));
            device.CreateShaderResourceView(&f1, Some(&srv_color), handle(1));

            let uav_motion = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            device.CreateUnorderedAccessView(&motion, None, Some(&uav_motion), handle(2));

            let mut srv_motion = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                ..Default::default()
            };
            srv_motion.Anonymous.Texture2D.MipLevels = 1;
            device.CreateShaderResourceView(&motion, Some(&srv_motion), handle(3));

            let uav_synth = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            device.CreateUnorderedAccessView(&synth, None, Some(&uav_synth), handle(4));

            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).ok()?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).ok()?;
            list.Close().ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            (heap, allocator, list, fence)
        };

        tracing::info!(
            width,
            height,
            grid_w,
            grid_h,
            format = format.0,
            "paced image-motion Frame Generation initialized (VICTORY_FRAME_GEN=1)"
        );

        Some(Self {
            width,
            height,
            format,
            grid_w,
            grid_h,
            frames: [f0, f1],
            motion,
            synth,
            heap,
            allocator,
            list,
            fence,
            fence_val: 0,
            capture_fence: unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()? },
            capture_signaled: 0,
            cur: 0,
            captured: 0,
            last_real: Instant::now(),
            failed: false,
            smoothed_ms: 48.0,
        })
    }

    pub(super) fn matches(&self, width: u32, height: u32, format: DXGI_FORMAT) -> bool {
        self.width == width && self.height == height && self.format == format
    }

    pub(super) fn wait_idle(&self) {
        // SAFETY: waiting on our own fence value signaled on the direct queue.
        unsafe {
            if self.fence.GetCompletedValue() < self.fence_val {
                let _ = self.fence.SetEventOnCompletion(self.fence_val, HANDLE::default());
            }
            if self.capture_fence.GetCompletedValue() < self.capture_signaled {
                let _ = self.capture_fence.SetEventOnCompletion(self.capture_signaled, HANDLE::default());
            }
        }
    }

    /// Called only after the real snapshot command list has been submitted.
    pub(super) fn signal_capture(&mut self, host: &Host) {
        if self.failed { return; }
        if unsafe { host.queue.Signal(&self.capture_fence, self.captured) }.is_ok() {
            self.capture_signaled = self.captured;
        } else {
            self.failed = true;
        }
    }

    /// Records the clean real frame copy into `frames[next]` inside the real
    /// present command list (before the FPS panel is drawn). Zero GPU wait.
    pub(super) fn record_capture(&mut self, copy: &HostList, src_in_copy_source: &ID3D12Resource) {
        let list = &copy.list;
        self.cur ^= 1;
        let dst = &self.frames[self.cur];
        copy.keep(dst);
        // SAFETY: `src_in_copy_source` is already in COPY_SOURCE; `dst` rests in COMMON.
        unsafe {
            list.ResourceBarrier(&[transition(
                dst,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            list.CopyResource(dst, src_in_copy_source);
            list.ResourceBarrier(&[transition(
                dst,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
        let now = Instant::now();
        let dt_ms = now.saturating_duration_since(self.last_real).as_secs_f64() * 1e3;
        self.last_real = now;
        if (8.0..=250.0).contains(&dt_ms) {
            self.smoothed_ms = self.smoothed_ms * 0.75 + dt_ms * 0.25;
        }
        self.captured += 1;
    }

    /// Synthesizes and presents one half-step optical-flow frame onto `back`.
    pub(super) fn generate_and_present(
        &mut self,
        host: &Host,
        back: &ID3D12Resource,
        step_scale: f32,
    ) -> bool {
        if self.failed || self.captured < 2 {
            return false;
        }
        // Do not enqueue synthetic work behind an unfinished real capture.
        if self.capture_signaled != self.captured
            || unsafe { self.capture_fence.GetCompletedValue() } < self.capture_signaled {
            return false;
        }
        let Some(pso) = pipelines(&host.device) else {
            return false;
        };
        // Non-blocking: if the previous generated frame has not finished on
        // the GPU yet, skip immediately so Frame Gen never stalls the queue.
        if self.fence_val > 0 && unsafe { self.fence.GetCompletedValue() } < self.fence_val {
            return false;
        }

        let cur_idx = self.cur as u32;
        let prev_idx = (self.cur ^ 1) as u32;
        // Resolution-proportional max search radius (44 px @ 1080p, 88 px @ 4K).
        let max_motion = (self.width as f32 / 1920.0 * 44.0).clamp(32.0, 96.0);
        let constants: [u32; 8] = [
            self.width,
            self.height,
            self.grid_w,
            self.grid_h,
            cur_idx,
            prev_idx,
            step_scale.to_bits(),
            max_motion.to_bits(),
        ];

        // SAFETY: allocator & list are idle; descriptors match root signature; all resources live.
        unsafe {
            if self.allocator.Reset().is_err() || self.list.Reset(&self.allocator, None).is_err() {
                return false;
            }
            let l = &self.list;
            l.ResourceBarrier(&[
                transition(
                    &self.frames[0],
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                ),
                transition(
                    &self.frames[1],
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                ),
                transition(
                    &self.motion,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
                transition(
                    &self.synth,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
            ]);

            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.SetComputeRootSignature(&pso.root);
            l.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, self.heap.GetGPUDescriptorHandleForHeapStart());

            // Pass 1: 16x16 hierarchical diamond SAD block motion estimation.
            l.SetPipelineState(&pso.motion);
            l.Dispatch(self.grid_w.div_ceil(8), self.grid_h.div_ceil(8), 1);

            l.ResourceBarrier(&[transition(
                &self.motion,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);

            // Pass 2: Full-res HUD-protected optical-flow half-step synthesis.
            l.SetPipelineState(&pso.synth);
            l.Dispatch(self.width.div_ceil(8), self.height.div_ceil(8), 1);

            l.ResourceBarrier(&[
                transition(
                    &self.synth,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
                transition(
                    back,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ]);
            l.CopyResource(back, &self.synth);



            l.ResourceBarrier(&[
                transition(
                    &self.frames[0],
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                transition(
                    &self.frames[1],
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                transition(
                    &self.motion,
                    D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                transition(
                    &self.synth,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                transition(
                    back,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_PRESENT,
                ),
            ]);
            if l.Close().is_err() {
                return false;
            }
            let Ok(cmd) = l.cast::<ID3D12CommandList>() else {
                return false;
            };
            host.queue.ExecuteCommandLists(&[Some(cmd)]);
            let next = self.fence_val + 1;
            if host.queue.Signal(&self.fence, next).is_err() {
                self.failed = true;
                return false;
            }
            self.fence_val = next;
        }
        true
    }
}

impl Drop for State {
    fn drop(&mut self) { self.wait_idle(); }
}

struct Signal {
    seq: u64,
    at: Option<Instant>,
    period: Duration,
    multiplier: u32,
}
static SIGNAL: (Mutex<Signal>, Condvar) = (
    Mutex::new(Signal { seq: 0, at: None, period: Duration::ZERO, multiplier: 2 }),
    Condvar::new(),
);
static WORKER_STARTED: OnceLock<()> = OnceLock::new();
static REAL_PENDING: AtomicBool = AtomicBool::new(false);

/// Cancel before taking the presenter lock, giving an arriving real frame priority.
pub(super) fn begin_real() {
    REAL_PENDING.store(true, Ordering::Release);
    let mut signal = SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
    signal.seq = signal.seq.wrapping_add(1);
    signal.at = None;
    SIGNAL.1.notify_one();
}

pub(super) fn notify_real_present(smoothed_ms: f64, world: bool) {
    REAL_PENDING.store(false, Ordering::Release);
    if !on() { ACTIVE_NOW.store(false, Ordering::Relaxed); return; }
    WORKER_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("victory-framegen".into()).spawn(worker_loop);
    });
    let mut signal = SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
    signal.seq = signal.seq.wrapping_add(1);
    signal.at = (world && !victory_core::settings::menu_open() && (16.0..=125.0).contains(&smoothed_ms))
        .then(Instant::now);
    signal.period = Duration::from_secs_f64(smoothed_ms.clamp(16.0, 125.0) / 1000.0);
    signal.multiplier = victory_core::settings::frame_generation_multiplier();
    SIGNAL.1.notify_one();
}

fn worker_loop() {
    let mut last_seq = 0;
    loop {
        let (seq, at, period, multiplier) = {
            let mut sig = SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
            while sig.seq == last_seq || sig.at.is_none() {
                sig = SIGNAL.1.wait(sig).unwrap_or_else(|e| e.into_inner());
            }
            last_seq = sig.seq;
            (sig.seq, sig.at.unwrap(), sig.period, sig.multiplier)
        };
        for step in 1..multiplier {
            let Some(delay) = slot_delay(period, multiplier, step, output_fps_limit()) else { break; };
            let deadline = at + delay;
            let mut sig = SIGNAL.0.lock().unwrap_or_else(|e| e.into_inner());
            while sig.seq == seq && Instant::now() < deadline {
                let delay = deadline.saturating_duration_since(Instant::now());
                sig = SIGNAL.1.wait_timeout(sig, delay).unwrap_or_else(|e| e.into_inner()).0;
            }
            if sig.seq != seq || !on() { break; }
            drop(sig);
            // Never catch up overdue frames in a burst; keep the real rendering thread first.
            let elapsed = Instant::now().saturating_duration_since(at);
            if REAL_PENDING.load(Ordering::Acquire)
                || !timely(period, delay, elapsed, output_fps_limit(), adaptive_window()) {
                break;
            }
            let recovered_late = elapsed.saturating_sub(delay) > Duration::from_millis(3);
            let Some(host) = super::host() else { break; };
            let Ok(mut guard) = host.presenter.try_lock() else { break; };
            if REAL_PENDING.load(Ordering::Acquire) { break; }
            let Some(p) = guard.as_mut() else { break; };
            let cap = output_fps_limit();
            if cap > 0 && p.meter.last_frame.elapsed() < Duration::from_secs_f64(1.0/f64::from(cap)) { continue; }
            let Some(fg) = p.framegen.as_mut() else { break; };
            // SAFETY: all swap chain access and FG resources are protected by the presenter lock.
            unsafe {
                let index = p.swap_chain.GetCurrentBackBufferIndex();
                let Ok(back) = p.swap_chain.GetBuffer::<ID3D12Resource>(index) else { break; };
                let prediction = if recovered_late {
                    // A recovered frame is shown later than the nominal
                    // midpoint; predict to its actual phase to avoid a
                    // slower pan followed by a larger jump to the native.
                    (elapsed.as_secs_f32() / period.as_secs_f32()).min(0.9)
                } else { step as f32 / multiplier as f32 };
                if !fg.generate_and_present(host, &back, prediction) { break; }
                let sync = u32::from(victory_core::settings::vsync());
                let flags = if p.allow_tearing && sync == 0 { windows::Win32::Graphics::Dxgi::DXGI_PRESENT_ALLOW_TEARING }
                    else { windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0) };
                let status = p.swap_chain.Present(sync, flags);
                let accepted_at = Instant::now();
                let line_due = p.meter.line_due();
                p.meter.record_present_at(p.hwnd, status, true, accepted_at);
                if status == windows::Win32::Foundation::S_OK {
                    if recovered_late {
                        static RECOVERED: AtomicU64 = AtomicU64::new(0);
                        let recovered = RECOVERED.fetch_add(1, Ordering::Relaxed) + 1;
                        if recovered.is_power_of_two() {
                            tracing::info!(recovered, "FG: late midpoint recovered within native/output spacing budget");
                        }
                    }
                    ACTIVE_NOW.store(true, Ordering::Relaxed);
                    p.panel.frame(line_due, true, accepted_at);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_late_midpoint_requires_room_before_the_next_native_frame() {
        let ms = Duration::from_millis;
        assert!(!timely(ms(60), ms(30), ms(34), 60, false));
        assert!(timely(ms(60), ms(30), ms(34), 60, true));
        assert!(!timely(ms(40), ms(20), ms(24), 60, true));
        assert!(!timely(ms(60), ms(30), ms(39), 60, true));
        assert!(!timely(ms(60), ms(30), ms(70), 60, true));
        // Every newly admitted late slot has enough spacing; never a catchup burst.
        for period in 16..=125 {
            for elapsed in 0..=150 {
                let (p, d, e) = (ms(period), ms(period / 2), ms(elapsed));
                if timely(p, d, e, 60, true) && !timely(p, d, e, 60, false) {
                    assert!(p.saturating_sub(e) >= Duration::from_secs_f64(1.0 / 60.0) + ms(3));
                }
            }
        }
    }
    #[test]
    fn output_cap_bounds_high_multipliers_without_a_catchup_burst() {
        let period = Duration::from_millis(50);
        assert_eq!(slot_delay(period, 6, 1, 60), Some(Duration::from_secs_f64(1.0/60.0)));
        assert_eq!(slot_delay(period, 6, 2, 60), Some(Duration::from_secs_f64(2.0/60.0)));
        assert_eq!(slot_delay(period, 6, 3, 60), None);
        assert_eq!(slot_delay(period, 2, 1, 60), Some(Duration::from_millis(25)));
    }
    #[test]
    fn motion_shaders_compile() {
        // Compile independently of host/game startup: failure must fail this test.
        super::super::compile(&format!("#define MOTION\n{SOURCE}"), s!("motion_est"), s!("cs_5_1")).unwrap();
        super::super::compile(&format!("#define SYNTH\n{SOURCE}"), s!("synthesize"), s!("cs_5_1")).unwrap();
    }
}
