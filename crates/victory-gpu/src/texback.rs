//! Textures shaders write that the title's own code then reads on the CPU.
//! On the console the CPU and the GPU share memory, so what a compute pass
//! stores into a texture is in title memory for the CPU to read. Here it stays
//! in the texture's host copy. The title's ocean is one: its wave passes write
//! a 256x256 height map (R32_FLOAT) and a displacement map (R32G32_FLOAT), and
//! its CPU code samples both, which is what boats float on; it read memory
//! nothing had written (run rw1, `VICTORY_READ_WATCH=1`: about 30 places in
//! the title read those two kinds), and boats sank.
//!
//! For textures of the kinds in `VICTORY_TEXTURE_BACK` (comma-separated
//! `<width>x<height>f<format>`; unset or `1`: the four water formats found by
//! the upstream trace; `0`: none), a list in which shaders write one copies it
//! into a read-back buffer of ours when it closes, and once the list has run
//! the texels are tiled into the texture's title memory in the console's
//! layout, as the console's GPU would have left them.
//!
//! shortcut: by kind, not by texture: textures of those kinds the title never
//! reads are copied back too (about a megabyte per such list). The copy shows
//! what the list's last write left; a title read in between sees the frame
//! before, as it would before the console's GPU has run.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;

/// The kinds copied back: (width, height, format).
fn kinds() -> &'static [(u64, u32, u32)] {
    static KINDS: OnceLock<Vec<(u64, u32, u32)>> = OnceLock::new();
    KINDS.get_or_init(|| {
        // Ocean/water simulation maps + GTA VI in-game phone camera photo (960x536)
        // and gallery thumbnail (536x536) render targets (R8G8B8A8/B8G8R8A8).
        const DEFAULT: &str = concat!(
            "256x256f41,256x256f16,64x64f16,128x128f36,",
            "960x536f28,960x536f29,960x536f87,960x536f91,",
            "536x536f28,536x536f29,536x536f87,536x536f91"
        );
        let list = match std::env::var("VICTORY_TEXTURE_BACK").as_deref() {
            Ok("1") | Err(_) => DEFAULT.to_owned(),
            Ok(spec) => spec.to_owned(),
        };
        let kinds: Vec<(u64, u32, u32)> = list
            .split(',')
            .filter_map(|k| {
                let (size, format) = k.trim().split_once('f')?;
                let (w, h) = size.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?, format.parse().ok()?))
            })
            .collect();
        if !kinds.is_empty() {
            tracing::info!(?kinds, "textures of these kinds that shaders write are copied back into title memory (VICTORY_TEXTURE_BACK)");
        }
        kinds
    })
}

/// Whether title texture `resource` is of a kind copied back.
pub(crate) fn wanted(resource: This) -> bool {
    let kinds = kinds();
    !kinds.is_empty()
        && crate::resource::texture_kind(resource).is_some_and(|k| kinds.contains(&k))
}

/// An outstanding write to a specific allocation. Mapping and resource
/// changes invalidate only the writes that could touch the replaced memory.
struct Ticket {
    owner: usize,
    at: usize,
    end: usize,
    valid: AtomicBool,
    /// Only this allocation's final write is excluded by an invalidation.
    /// Disjoint textures must not serialize on the global ticket registry.
    landing: Mutex<()>,
    /// Console copy writes allocation memory even if its view is released.
    copy: bool,
}

static TICKETS: Mutex<Vec<Weak<Ticket>>> = Mutex::new(Vec::new());
static TRACKING: AtomicBool = AtomicBool::new(false);
static COPY_TRACKING: AtomicBool = AtomicBool::new(false);

fn track(owner: usize, at: usize, end: usize) -> Arc<Ticket> {
    track_copy(owner, at, end, false)
}

fn track_copy(owner: usize, at: usize, end: usize, copy: bool) -> Arc<Ticket> {
    if copy { COPY_TRACKING.store(true, Ordering::Relaxed); }
    let ticket = Arc::new(Ticket { owner, at, end, valid: AtomicBool::new(true), landing: Mutex::new(()), copy });
    let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|weak| weak.strong_count() != 0);
    tickets.push(Arc::downgrade(&ticket));
    TRACKING.store(true, Ordering::Relaxed);
    ticket
}

fn invalidate(matches: impl Fn(&Ticket) -> bool) {
    if !TRACKING.load(Ordering::Relaxed) {
        return;
    }
    let mut waiting = Vec::new();
    {
        let mut tickets = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
        tickets.retain(|weak| {
            let Some(ticket) = weak.upgrade() else { return false };
            if matches(&ticket) {
                // Publish cancellation before leaving the registry. A writer
                // that has not entered its ticket lock will then skip it.
                ticket.valid.store(false, Ordering::Release);
                waiting.push(ticket);
            }
            true
        });
    }
    // A free/remap still waits for an already active write before memory can
    // be reused. Do not retain the registry while waiting: other allocations
    // can land, be registered, or be released independently.
    for ticket in waiting {
        drop(ticket.landing.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

pub(crate) fn released(owner: usize) {
    invalidate(|ticket| !ticket.copy && ticket.owner == owner);
}

pub(crate) fn replaced(at: usize) {
    invalidate(|ticket| !ticket.copy && ticket.at == at);
}

pub(crate) fn remapped(at: usize, len: usize) {
    let end = at.saturating_add(len);
    invalidate(|ticket| at < ticket.end && ticket.at < end);
}

/// Ordinary shader readbacks are invalidated with their resource owner.
/// Only explicit copy tickets can outlive a view, so the stable FOX path
/// must not scan the ticket table on every unrelated buffer allocation free.
pub(crate) fn freed(at: usize, len: usize) {
    if COPY_TRACKING.load(Ordering::Relaxed) { remapped(at, len); }
}

pub(crate) struct Target {
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    subs: u64,
}

// Keep the installed FOX path unless this experimental coherence path is
// explicitly selected. Its broader writebacks have not passed visual QA.
pub(crate) fn copies_back() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_COPY_BACK").is_ok_and(|v| v == "1"))
}

fn sub_bits(sub: Option<u32>) -> u64 { sub.and_then(|s| 1u64.checked_shl(s)).unwrap_or(u64::MAX) }
fn has(subs: u64, i: usize) -> bool { 1u64.checked_shl(i as u32).is_none_or(|bit| subs & bit != 0) }

impl Target {
    pub(crate) fn new(resource: This) -> Option<Self> {
        Self::make(resource, false, u64::MAX)
    }

    /// Adapted from voidopcode/vilocity4b42c46, GPL-3.0-or-later.
    pub(crate) fn copied(resource: This, sub: Option<u32>) -> Option<Self> {
        Self::make(resource, true, sub_bits(sub))
    }

    pub(crate) fn also(&mut self, sub: Option<u32>) {
        self.subs |= sub_bits(sub);
        if !self.ticket.copy {
            self.ticket = track_copy(self.owner(), self.ticket.at, self.ticket.end, true);
        }
    }

    fn make(resource: This, copied: bool, subs: u64) -> Option<Self> {
        // Keep the host copy independently of the title's resource lifetime.
        let copy = crate::resource::host_copy(resource)?;
        if copy.base != 0 { return None; }
        let _mapping = crate::watch::title_memory_reading();
        let (layout, at, size) = crate::resource::title_texture(resource)?;
        if !layout.addressable() { return None; }
        let end = at.checked_add(size).filter(|&end| at != 0 && end > at)?;
        let ticket = if copied { track_copy(resource as usize, at, end, true) } else { track(resource as usize, at, end) };
        Some(Self { copy, layout, ticket, subs })
    }

    pub(crate) fn owner(&self) -> usize { self.ticket.owner }
}

/// A pooled D3D12 readback buffer (`D3D12_HEAP_TYPE_READBACK`).
struct PooledReadback {
    size: u64,
    buffer: ID3D12Resource,
}

// SAFETY: D3D12 resources are free-threaded; pool entries have a single owner.
unsafe impl Send for PooledReadback {}

static READBACK_POOL: Mutex<Vec<PooledReadback>> = Mutex::new(Vec::new());

fn take_readback(host: &crate::host::Host, needed: u64) -> Option<(u64, ID3D12Resource)> {
    let min_size = needed.max(4096);
    let max_size = min_size.saturating_mul(2).max(64 << 10);
    {
        let mut pool = READBACK_POOL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = pool
            .iter()
            .enumerate()
            .filter(|(_, b)| b.size >= min_size && b.size <= max_size)
            .min_by_key(|(_, b)| b.size)
            .map(|(i, _)| i)
        {
            let entry = pool.swap_remove(i);
            return Some((entry.size, entry.buffer));
        }
    }
    let size = min_size.next_power_of_two().max(32 << 10);
    let buffer = host.read_back_buffer(size)?;
    Some((size, buffer))
}

fn return_readback(size: u64, buffer: ID3D12Resource) {
    const MAX_BUFFERS: usize = 64;
    const MAX_BYTES: u64 = 64 << 20;
    if size > MAX_BYTES { crate::host::drop_async(buffer); return; }
    let mut evicted = Vec::new();
    {
        let mut pool = READBACK_POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.push(PooledReadback { size, buffer });
        let mut total: u64 = pool.iter().map(|b| b.size).sum();
        while (pool.len() > MAX_BUFFERS || total > MAX_BYTES) && pool.len() > 1 {
            let old = pool.remove(0);
            total = total.saturating_sub(old.size);
            evicted.push(old);
        }
    }
    if !evicted.is_empty() {
        crate::host::drop_async(evicted);
    }
}

/// The readback resources and the allocation the pixels belong to.
pub(crate) struct Back {
    buffer: Option<(u64, ID3D12Resource)>,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    mips: u32,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    subs: u64,
}

// SAFETY: `Back` owns a free-threaded D3D12 readback buffer and an `Arc<Ticket>`
// synchronized via `ticket.valid` + `ticket.landing` with all invalidations.
unsafe impl Send for Back {}

impl Drop for Back {
    fn drop(&mut self) {
        if let Some((size, buffer)) = self.buffer.take() {
            return_readback(size, buffer);
        }
    }
}

impl Back {
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.ticket.at, self.ticket.end)
    }
}

/// Records a host copy from a texture already in COPY_SOURCE.
pub(crate) fn record(list: &ID3D12GraphicsCommandList, target: Target) -> Option<Back> {
    if !target.ticket.valid.load(Ordering::Acquire) {
        return None;
    }
    let host = crate::host::host()?;
    let texture = &target.copy.texture;
    // SAFETY: a live texture kept through the command list's state tracking.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels.max(1));
    let subresources = mips * u32::from(desc.DepthOrArraySize.max(1));
    let n = subresources as usize;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); n];
    let mut rows = vec![0u32; n];
    let mut total = 0u64;
    // Pack only written levels: a small mip must not allocate a readback
    // buffer for the whole high-resolution chain. Include row-end padding.
    for i in 0..n {
        if !has(target.subs, i) { continue; }
        let mut bytes = 0;
        let offset = total.next_multiple_of(512);
        // SAFETY: one in-range subresource and one output entry.
        unsafe { host.device.GetCopyableFootprints(&desc, i as u32, 1, offset,
            Some(&mut footprints[i]), Some(&mut rows[i]), None, Some(&mut bytes)); }
        let f = footprints[i].Footprint;
        let pitched = u64::from(f.RowPitch).checked_mul(u64::from(rows[i]))?.checked_mul(u64::from(f.Depth))?;
        total = footprints[i].Offset.checked_add(pitched)?;
    }
    if total == 0 { return None; }
    let (buf_size, buffer) = take_readback(host, total)?;
    for (i, footprint) in footprints.iter().enumerate() {
        if !has(target.subs, i) { continue; }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
        };
        // SAFETY: an open list; the texture is in the copy-source state.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
    Some(Back { buffer: Some((buf_size, buffer)), footprints, rows, mips, layout: target.layout, ticket: target.ticket, subs: target.subs })
}

thread_local! {
    static TILED_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static BEFORE_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Offloads non-blocking ocean/wave texture readbacks (`!copy && size <= 1 MiB`)
/// to a dedicated background worker with per-allocation latest-wins coalescing
/// so `victory-relay` never stalls 20–92 ms/frame tiling wave heightmaps.
/// Explicit `gpu_copy` readbacks and larger phone-camera readbacks (`> 1 MiB`)
/// continue to land synchronously before fences signal.
pub(crate) fn land_or_enqueue(backs: Vec<Back>) {
    if backs.is_empty() {
        return;
    }
    const ASYNC_MAX_BYTES: usize = 1024 * 1024;
    let mut sync_backs = Vec::new();
    let mut async_backs = Vec::new();
    for b in backs {
        let (at, end) = b.range();
        let size = end.saturating_sub(at);
        if !b.ticket.copy && size <= ASYNC_MAX_BYTES {
            async_backs.push(b);
        } else {
            sync_backs.push(b);
        }
    }
    if !sync_backs.is_empty() {
        land_slice(&sync_backs);
    }
    if !async_backs.is_empty() {
        enqueue_async(async_backs);
    }
}

fn enqueue_async(backs: Vec<Back>) {
    use std::sync::Condvar;
    const MAX_QUEUED: usize = 64;
    struct AsyncQueue {
        pending: Mutex<Vec<Back>>,
        ready: Condvar,
    }
    static WORKER: OnceLock<Arc<AsyncQueue>> = OnceLock::new();
    let queue = WORKER.get_or_init(|| {
        let q = Arc::new(AsyncQueue {
            pending: Mutex::new(Vec::new()),
            ready: Condvar::new(),
        });
        let worker_q = Arc::clone(&q);
        let _ = std::thread::Builder::new()
            .name("victory-texback".into())
            .spawn(move || {
                // Keep below normal so RAGE and `victory-submit` always win CPU cores.
                unsafe {
                    use windows_sys::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                    };
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                loop {
                    let batch = {
                        let mut guard = worker_q.pending.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_empty() {
                            guard = worker_q.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        std::mem::take(&mut *guard)
                    };
                    // Tile directly on `victory-texback` (NEVER acquire `victory-land`'s
                    // global `Pool::turn` Mutex from a BELOW_NORMAL worker, which caused
                    // priority inversion against `victory-relay`!).
                    land_async_batch(&batch);
                    drop(batch);
                }
            });
        q
    });
    let mut guard = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
    for b in backs {
        let key = (b.ticket.owner, b.ticket.at, b.ticket.end, b.mips, b.subs);
        if let Some(pos) = guard.iter().position(|e| {
            (e.ticket.owner, e.ticket.at, e.ticket.end, e.mips, e.subs) == key
        }) {
            guard[pos] = b;
        } else {
            guard.push(b);
        }
    }
    if guard.len() > MAX_QUEUED {
        let drop_n = guard.len() - MAX_QUEUED;
        guard.drain(..drop_n);
    }
    drop(guard);
    queue.ready.notify_one();
}

/// Deduplicates and lands an async batch directly on `victory-texback` without
/// touching `crate::land::each()` (zero `Pool::turn` contention with `victory-relay`).
fn land_async_batch(backs: &[Back]) {
    let active = newest_readbacks(backs.len(), |i| {
        let b = &backs[i];
        (b.buffer.is_some() && b.ticket.valid.load(Ordering::Acquire))
            .then_some((b.ticket.owner, b.ticket.at, b.ticket.end, b.mips, b.subs, b.ticket.copy))
    });
    for i in active {
        land(&backs[i]);
    }
}

/// Lands a slice of texture readbacks, parallelizing across the landing pool
/// when multiple disjoint textures are present.
pub(crate) fn land_slice(backs: &[Back]) {
    if backs.is_empty() {
        return;
    }
    if backs.len() == 1 {
        land(&backs[0]);
        return;
    }
    // Repeated water writes in one completed flight only need their last
    // complete readback. Preserve aliases, different mip coverage and the
    // original ordering wherever ranges overlap. Invalid later resources
    // must not discard an earlier still-valid allocation's data.
    // Inspired by XaviFortes/VIctory-RDNA's per-flight readback dedup (GPL3).
    let active = newest_readbacks(backs.len(), |i| {
        let b=&backs[i];
        (b.buffer.is_some() && b.ticket.valid.load(Ordering::Acquire))
            .then_some((b.ticket.owner,b.ticket.at,b.ticket.end,b.mips,b.subs,b.ticket.copy))
    });
    if active.is_empty() { return; }
    if active.len()==1 { land(&backs[active[0]]);return; }
    let mut ranges: Vec<_> = active.iter().map(|&i| backs[i].range()).collect();
    ranges.sort_unstable();
    let disjoint = ranges.windows(2).all(|w| w[0].1<=w[1].0);
    if !disjoint {
        for i in active {
            land(&backs[i]);
        }
        return;
    }
    struct SyncSlice<'a>(&'a [Back]);
    // SAFETY: each worker accesses a distinct `Back` with its own D3D12
    // readback buffer and disjoint title memory range.
    unsafe impl Sync for SyncSlice<'_> {}
    let slice = SyncSlice(backs);
    crate::land::each(active.len(), &|i| land(&slice.0[active[i]]));
}

fn newest_readbacks<K: Ord>(count: usize, mut key: impl FnMut(usize)->Option<K>) -> Vec<usize> {
    let mut seen=std::collections::BTreeSet::new();
    let mut active=Vec::with_capacity(count);
    for i in (0..count).rev() {
        if let Some(key)=key(i) && seen.insert(key) { active.push(i); }
    }
    active.reverse();
    active
}

/// Once the list has run, tile its texels back into the same title allocation.
pub(crate) fn land(back: &Back) {
    static COPIED: AtomicU64 = AtomicU64::new(0);
    static STALE: AtomicU64 = AtomicU64::new(0);
    let Some((_, buffer)) = back.buffer.as_ref() else {
        return;
    };
    if !back.ticket.valid.load(Ordering::Acquire) {
        let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped.is_power_of_two() {
            tracing::info!(skipped, "skipping texture readbacks whose title allocation changed");
        }
        return;
    }
    let (at, end) = back.range();
    let size = end - at;
    TILED_SCRATCH.with(|cell| {
        let mut tiled = cell.borrow_mut();
        tiled.resize(size, 0);
        // Keep title bytes the subresources do not cover. Hold `MAPPING.read()`
        // ONLY for the title-memory read, then release it during pure-CPU
        // Map/tile/Unmap so `xmem` streaming (`MAPPING.write()`) never stalls.
        {
            let _mapping = crate::watch::title_memory_reading();
            if !crate::host::read_into(at as *const u8, &mut tiled[..size]) {
                return;
            }
        }
        BEFORE_SCRATCH.with(|cell| {
        let mut before = cell.borrow_mut();
        if back.ticket.copy { before.clear(); before.extend_from_slice(&tiled[..size]); }
        let mut data = std::ptr::null_mut();
        // SAFETY: our read-back buffer, written by the list that has run.
        unsafe {
            if buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
                return;
            }
        }
        for (i, (footprint, &rows)) in back.footprints.iter().zip(&back.rows).enumerate() {
            if !has(back.subs, i) { continue; }
            let (mip, slice) = (i as u32 % back.mips, i as u32 / back.mips);
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            let len = pitch * rows as usize * f.Depth as usize;
            // SAFETY: the subresource's part of the mapped buffer.
            let linear = unsafe { std::slice::from_raw_parts(data.cast::<u8>().add(footprint.Offset as usize), len) };
            if let Err(e) = back.layout.tile(&mut tiled[..size], mip, slice, linear, pitch, pitch * rows as usize) {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| tracing::warn!(?e, mip, slice, "a texture copied back could not be tiled"));
                // SAFETY: mapped above.
                unsafe { buffer.Unmap(0, None) };
                return;
            }
        }
        // SAFETY: mapped above.
        unsafe { buffer.Unmap(0, None) };
        {
            let _mapping = crate::watch::title_memory_reading();
            let _ticket_guard = back.ticket.landing.lock().unwrap_or_else(|e| e.into_inner());
            if !back.ticket.valid.load(Ordering::Acquire) {
                let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
                if skipped.is_power_of_two() {
                    tracing::info!(skipped, "skipping texture readbacks whose title allocation changed");
                }
                return;
            }
            if back.ticket.copy {
                // Preserve CPU writes that occurred while the readback was
                // tiled. Only changed pages enter the compare-and-store path.
                for (start, end) in changed_pages(&before[..size], &tiled[..size]) {
                    if crate::shadow::put_changed(at + start, &before[start..end], &tiled[start..end]) > 0 {
                        // Placed views with different shapes must see the GPU's
                        // new bytes on their next use, without a periodic wait.
                        crate::descriptor::host::remapped(at + start, end - start);
                    }
                }
            } else {
                crate::host::copy_mapped(at as *mut u8, tiled.as_ptr(), size, true);
            }
        }
        let copied = COPIED.fetch_add(1, Ordering::Relaxed) + 1;
        if copied == 1 || copied.is_multiple_of(128) {
            tracing::info!(copied, bytes = size, gpu_copy = back.ticket.copy, subresources = back.subs, "texture readback landed");
        }
        });
    });
}

fn changed_pages(old: &[u8], new: &[u8]) -> Vec<(usize, usize)> {
    const PAGE: usize = 4096;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (i, (a, b)) in old.chunks(PAGE).zip(new.chunks(PAGE)).enumerate() {
        if a == b { continue; }
        let (start, end) = (i * PAGE, i * PAGE + b.len());
        match runs.last_mut() {
            Some(last) if last.1 == start => last.1 = end,
            _ => runs.push((start, end)),
        }
    }
    runs
}


#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_remap_and_release_wait_only_for_their_own_landing() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let owner = 0x7f01_1234usize;
        let at = 0x7f01_0000usize;
        let active = super::track(owner, at, at + 4096);
        let unrelated = super::track(owner + 1, at + 8192, at + 12288);
        let written = std::sync::atomic::AtomicBool::new(false);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let (released_tx, released_rx) = mpsc::channel();
        let (remapped_tx, remapped_rx) = mpsc::channel();
        let (unrelated_tx, unrelated_rx) = mpsc::channel();
        let mut independent = false;
        let mut release_waited = false;
        let mut remap_waited = false;
        std::thread::scope(|scope| {
            let active = &active;
            let written = &written;
            scope.spawn(move || {
                let _guard = active.landing.lock().unwrap();
                assert!(active.valid.load(std::sync::atomic::Ordering::Acquire));
                entered_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                written.store(true, std::sync::atomic::Ordering::Release);
            });
            entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            scope.spawn(move || {
                super::released(owner);
                released_tx.send(written.load(std::sync::atomic::Ordering::Acquire)).unwrap();
            });
            scope.spawn(move || {
                super::remapped(at, 4096);
                remapped_tx.send(written.load(std::sync::atomic::Ordering::Acquire)).unwrap();
            });
            // Seeing cancellation proves an invalidator has entered its
            // registry phase rather than simply not being scheduled yet.
            let deadline = Instant::now() + Duration::from_secs(2);
            while active.valid.load(std::sync::atomic::Ordering::Acquire) && Instant::now() < deadline {
                std::thread::yield_now();
            }
            scope.spawn(move || {
                super::released(owner + 1);
                unrelated_tx.send(()).unwrap();
            });
            independent = unrelated_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            release_waited = released_rx.try_recv().is_err();
            remap_waited = remapped_rx.try_recv().is_err();
            // Release before asserting so even a failed regression cannot
            // leave scoped threads stuck behind the simulated GPU landing.
            finish_tx.send(()).unwrap();
            assert!(released_rx.recv_timeout(Duration::from_secs(2)).unwrap());
            assert!(remapped_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        });
        assert!(independent, "another allocation's release must not wait on this landing");
        assert!(release_waited && remap_waited, "reuse must wait until the active write has finished");
        assert!(!active.valid.load(std::sync::atomic::Ordering::Acquire));
        assert!(!unrelated.valid.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn freeing_allocation_cancels_copy_before_allocator_reuse() {
        let memory = crate::resource::Memory::zeroed(4096, 4096).unwrap();
        let at = memory.address() as usize;
        let copy = super::track_copy(0x7000, at, at + 4096, true);
        let ordinary = super::track(0x7000, at, at + 4096);
        // Releasing just the view still permits the console copy to land.
        super::released(0x7000);
        assert!(copy.valid.load(std::sync::atomic::Ordering::Acquire));
        assert!(!ordinary.valid.load(std::sync::atomic::Ordering::Acquire));
        drop(memory);
        assert!(!copy.valid.load(std::sync::atomic::Ordering::Acquire));
    }
    use super::*;

    #[test]
    fn a_copy_keeps_its_allocation_when_only_the_view_is_released() {
        let copied = track_copy(0x8811, 0x8800_0000, 0x8801_0000, true);
        let ordinary = track(0x8811, 0x8800_0000, 0x8801_0000);
        released(0x8811);
        replaced(0x8800_0000);
        assert!(copied.valid.load(Ordering::Acquire));
        assert!(!ordinary.valid.load(Ordering::Acquire));
        remapped(0x8800_1000, 4096);
        assert!(!copied.valid.load(Ordering::Acquire), "a changed mapping cancels the queued write");
    }

    #[test]
    fn a_gpu_copy_of_one_compressed_mip_preserves_all_other_title_bytes() {
        let Some(host) = crate::host::host() else { return };
        let words = [3u32, 0, 0, 0, 512, 0, 256, 0x8_0001, 98, 1, 0, 0x105, 0, 0];
        // SAFETY: ResourceDesc's 56-byte word representation.
        let desc = unsafe { words.as_ptr().cast::<crate::resource::ResourceDesc>().read_unaligned() };
        let texture = crate::resource::texture_layout(&desc).unwrap();
        let layout = &texture.planes[0].layout;
        // Placed resource objects live for the test process; their backing
        // bytes must as well. This is a small, single allocation.
        let memory = Box::leak(vec![0x11u8; texture.size as usize].into_boxed_slice());
        let mut expected = memory.to_vec();
        let resource = crate::resource::texture_at(memory.as_ptr() as u64, &words).unwrap();
        let copy = crate::resource::host_copy(resource).unwrap();
        assert_eq!(copy.base, 0);
        let mip = 2;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0;
        let mut bytes = 0;
        // SAFETY: one subresource of a live texture.
        unsafe { host.device.GetCopyableFootprints(&copy.texture.GetDesc(), mip, 1, 0,
            Some(&mut footprint), Some(&mut rows), None, Some(&mut bytes)); }
        let len = footprint.Footprint.RowPitch as usize * rows as usize;
        let (upload, data) = host.upload_buffer(len as u64).unwrap();
        // SAFETY: our mapped upload buffer.
        unsafe { data.write_bytes(0x59, len); }
        let list = host.new_list().unwrap();
        list.keep(&upload);
        crate::list::ensure_state(&list, resource, 0x400);
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(&upload) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: mip },
        };
        // SAFETY: an open list, two held resources and matching footprints.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None); }
        crate::list::ensure_state(&list, resource, 0x800);
        let back = record(&list.list, Target::copied(resource, Some(mip)).unwrap()).unwrap();
        assert!(back.buffer.as_ref().unwrap().0 < texture.size, "only the small mip is read back");
        list.close();
        host.execute(&[&list]);
        crate::host::settle_for_fence();
        land(&back);
        let pitch = footprint.Footprint.RowPitch as usize;
        layout.tile(&mut expected, mip, 0, &vec![0x59; len], pitch, pitch * rows as usize).unwrap();
        assert_eq!(&*memory, expected, "copied mip visible through CPU memory; untouched mips retained");
    }

    #[test]
    fn repeated_readbacks_preserve_aliases_mip_coverage_and_invalid_tails() {
        let keys=[Some((1,0,64,1)),Some((2,0,64,1)),Some((1,0,64,1)),Some((1,0,64,2)),None];
        assert_eq!(newest_readbacks(keys.len(),|i|keys[i]),[1,2,3]);
    }

    #[test]
    fn deduplication_preserves_the_final_bytes_of_overlapping_writes() {
        let mut seed=7u32;
        for _ in 0..100 {
            let mut entries=Vec::new();
            for _ in 0..100 {
                seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let owner=(seed as usize%8)+1;
                let from=(owner%4)*16;
                entries.push((owner,from,from+32,1,seed%7!=0));
            }
            let order=newest_readbacks(entries.len(),|i| {
                let (a,b,c,d,valid)=entries[i];valid.then_some((a,b,c,d))
            });
            let apply=|order:Vec<usize>| {
                let mut out=[0u8;128];
                for i in order {
                    let (_,from,to,_,valid)=entries[i];
                    if valid { out[from..to].fill((i+1) as u8); }
                }
                out
            };
            assert_eq!(apply(order),apply((0..entries.len()).collect()));
        }
    }

    #[test]
    fn only_readbacks_for_changed_allocations_are_invalidated() {
        let first = track(91, 0x1000, 0x2000);
        let next = track(92, 0x2000, 0x3000);
        let far = track(93, 0x4000, 0x5000);

        remapped(0x0f00, 0x200);
        assert!(!first.valid.load(Ordering::Acquire));
        assert!(next.valid.load(Ordering::Acquire));
        replaced(0x2000);
        assert!(!next.valid.load(Ordering::Acquire));
        assert!(far.valid.load(Ordering::Acquire));

        released(93);
        assert!(!far.valid.load(Ordering::Acquire));
        assert!(track(94, 0x2000, 0x3000).valid.load(Ordering::Acquire));
    }
}
