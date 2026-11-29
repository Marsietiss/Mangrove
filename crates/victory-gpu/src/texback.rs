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
//! Only the mips and array slices the list's unordered access views of the
//! texture expose are copied (their union; a view without a description
//! exposes mip 0 of every slice), so title memory the list never wrote keeps
//! what it had rather than what an earlier list left on the host
//! (fxceless/victory-fork #1152, as ported to fever308/victory-corgi
//! 0aa32360). `VICTORY_TEXBACK_UNION=0`: every mip and slice, as before.
//! Layouts without an address equation are not copied at all (their tiling
//! fails). The `texture readback landed` line counts the bindings
//! (`restricted_bindings`: those exposing part of the texture) and the
//! subresources copied and skipped.
//!
//! shortcut: by kind, not by texture: textures of those kinds the title never
//! reads are copied back too (about a megabyte per such list). The copy shows
//! what the list's last write left; a title read in between sees the frame
//! before, as it would before the console's GPU has run.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;

use crate::object::This;

/// The kinds copied back: (width, height, format).
fn kinds() -> &'static [(u64, u32, u32)] {
    static KINDS: OnceLock<Vec<(u64, u32, u32)>> = OnceLock::new();
    KINDS.get_or_init(|| {
        const DEFAULT: &str = "256x256f41,256x256f16,64x64f16,128x128f36";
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

/// Whether only the subresources the list's views expose are copied
/// (`VICTORY_TEXBACK_UNION`, on unless `0`).
fn union() -> bool {
    static UNION: OnceLock<bool> = OnceLock::new();
    *UNION.get_or_init(|| {
        let on = std::env::var("VICTORY_TEXBACK_UNION").as_deref() != Ok("0");
        if !on {
            tracing::info!("texture readbacks copy every mip and slice (VICTORY_TEXBACK_UNION=0)");
        }
        on
    })
}

/// What an unordered access view of a texture can write.
#[derive(Debug, PartialEq, Eq)]
enum Exposed {
    /// Every subresource (a view the readback does not read).
    All,
    /// Mip `mip` of slices `first..end`.
    Part { mip: u32, first: u32, end: u32 },
    /// Nothing the texture has (another plane, or outside it).
    Nothing,
}

/// What a view with description `desc` (none: the default view) of a
/// texture of `mips` mips and `slices` array slices can write.
fn exposed(desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>, mips: u32, slices: u32) -> Exposed {
    // The default view: mip 0 of every slice.
    let Some(desc) = desc else {
        return Exposed::Part { mip: 0, first: 0, end: slices };
    };
    let (mip, first, count, plane) = match desc.ViewDimension {
        D3D12_UAV_DIMENSION_TEXTURE2D => {
            // SAFETY: the member named by ViewDimension.
            let v = unsafe { desc.Anonymous.Texture2D };
            // A 2D view of an array texture is of its slice 0.
            (v.MipSlice, 0, 1, v.PlaneSlice)
        }
        D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
            // SAFETY: the member named by ViewDimension.
            let v = unsafe { desc.Anonymous.Texture2DArray };
            (v.MipSlice, v.FirstArraySlice, v.ArraySize, v.PlaneSlice)
        }
        _ => return Exposed::All,
    };
    // UINT_MAX: every slice from the first.
    let end = if count == u32::MAX { Some(slices) } else { first.checked_add(count) };
    match end {
        Some(end) if plane == 0 && mip < mips && first < end && end <= slices => {
            Exposed::Part { mip, first, end }
        }
        _ => Exposed::Nothing,
    }
}

/// Array slices of `layout` as subresources count them (a 3D texture's
/// depth is one).
fn slices(layout: &victory_formats::texture::Layout) -> u32 {
    if layout.desc.dimension == victory_formats::texture::Dimension::Tex3d {
        1
    } else {
        layout.desc.depth.max(1)
    }
}

/// Readbacks landed since the start ([`land`]).
struct Landed {
    copies: u64,
    bindings: u64,
    restricted_bindings: u64,
    copied_subresources: u64,
    skipped_subresources: u64,
}

static LANDED: Mutex<Landed> = Mutex::new(Landed {
    copies: 0,
    bindings: 0,
    restricted_bindings: 0,
    copied_subresources: 0,
    skipped_subresources: 0,
});

/// An outstanding write to a specific allocation. Mapping and resource
/// changes invalidate only the writes that could touch the replaced memory.
struct Ticket {
    owner: usize,
    at: usize,
    end: usize,
    valid: AtomicBool,
}

static TICKETS: Mutex<Vec<Weak<Ticket>>> = Mutex::new(Vec::new());
static TRACKING: AtomicBool = AtomicBool::new(false);

fn track(owner: usize, at: usize, end: usize) -> Arc<Ticket> {
    let ticket = Arc::new(Ticket { owner, at, end, valid: AtomicBool::new(true) });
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
    TICKETS.lock().unwrap_or_else(|e| e.into_inner()).retain(|weak| {
        let Some(ticket) = weak.upgrade() else { return false };
        if matches(&ticket) {
            ticket.valid.store(false, Ordering::Release);
        }
        true
    });
}

pub(crate) fn released(owner: usize) {
    invalidate(|ticket| ticket.owner == owner);
}

pub(crate) fn replaced(at: usize) {
    invalidate(|ticket| ticket.at == at);
}

pub(crate) fn remapped(at: usize, len: usize) {
    let end = at.saturating_add(len);
    invalidate(|ticket| at < ticket.end && ticket.at < end);
}

pub(crate) struct Target {
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    /// The (slice, mip) pairs the list's views expose, in subresource order.
    subresources: BTreeSet<(u32, u32)>,
    bindings: u64,
    restricted_bindings: u64,
}

impl Target {
    /// For a write through a view with description `view` (none: the
    /// default view); none if it exposes nothing.
    pub(crate) fn new(resource: This, view: Option<&[u32; 10]>) -> Option<Self> {
        // Keep the host copy independently of the title's resource lifetime.
        let copy = crate::resource::host_copy(resource)?;
        let _mapping = if crate::watch::mapping_stripes() == 1 {
            crate::watch::title_memory_reading()
        } else {
            let (_, at, size) = crate::resource::title_texture(resource)?;
            crate::watch::reading_range(at, size)
        };
        let (layout, at, size) = crate::resource::title_texture(resource)?;
        let end = at.checked_add(size).filter(|&end| at != 0 && end > at)?;
        if !_mapping.covers(at, size) { return None; }
        let ticket = track(resource as usize, at, end);
        let mut target = Self {
            copy,
            layout,
            ticket,
            subresources: BTreeSet::new(),
            bindings: 0,
            restricted_bindings: 0,
        };
        target.include(view);
        (!target.subresources.is_empty()).then_some(target)
    }

    pub(crate) fn owner(&self) -> usize { self.ticket.owner }

    /// Another write in the list, through a view with description `view`:
    /// what it exposes is copied too.
    pub(crate) fn include(&mut self, view: Option<&[u32; 10]>) {
        let (mips, slices) = (self.layout.desc.mips.max(1), slices(&self.layout));
        let exposed = if union() {
            let desc = view.map(crate::descriptor::host::uav_desc);
            exposed(desc.as_ref(), mips, slices)
        } else {
            Exposed::All
        };
        let (mip_range, first, end) = match exposed {
            Exposed::All => (0..mips, 0, slices),
            Exposed::Part { mip, first, end } => (mip..mip + 1, first, end),
            Exposed::Nothing => return,
        };
        self.bindings += 1;
        self.restricted_bindings += u64::from(mip_range.len() < mips as usize || end - first < slices);
        for slice in first..end {
            self.subresources.extend(mip_range.clone().map(|mip| (slice, mip)));
        }
    }

    /// Whether the title layout can take the texels back: one without an
    /// address equation fails to tile in [`land`], so it is not copied.
    pub(crate) fn can_tile(&self) -> bool {
        if self.layout.addressable() {
            return true;
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                layout = ?self.layout.desc,
                subresources = self.subresources.len(),
                "skipping texture readback: the title layout has no address equation"
            );
        });
        false
    }
}

/// A subresource in the read-back buffer.
struct Subresource {
    mip: u32,
    slice: u32,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    rows: u32,
}

/// The readback resources and the allocation the pixels belong to.
pub(crate) struct Back {
    buffer: ID3D12Resource,
    subresources: Vec<Subresource>,
    layout: victory_formats::texture::Layout,
    ticket: Arc<Ticket>,
    bindings: u64,
    restricted_bindings: u64,
}

impl Back {
    pub(crate) fn range(&self) -> (usize, usize) {
        (self.ticket.at, self.ticket.end)
    }
}

/// Records a host copy from a texture already in COPY_SOURCE.
pub(crate) fn record(list: &ID3D12GraphicsCommandList, target: Target) -> Option<Back> {
    if target.subresources.is_empty() || !target.ticket.valid.load(Ordering::Acquire) {
        return None;
    }
    let host = crate::host::host()?;
    let texture = &target.copy.texture;
    // SAFETY: a live texture kept through the command list's state tracking.
    let desc = unsafe { texture.GetDesc() };
    let mips = u32::from(desc.MipLevels.max(1));
    let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        1
    } else {
        u32::from(desc.DepthOrArraySize.max(1))
    };
    let mut subresources = Vec::with_capacity(target.subresources.len());
    let mut total = 0u64;
    for &(slice, mip) in &target.subresources {
        // A subresource the host texture lacks would be a bad copy (and a
        // removed device).
        if mip >= mips || slice >= slices {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(mip, slice, mips, slices, "a texture readback names a subresource the host texture lacks")
            });
            continue;
        }
        let offset = total.checked_next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT))?;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut rows = 0;
        // SAFETY: outputs for one subresource of the live texture.
        unsafe {
            host.device.GetCopyableFootprints(
                &desc,
                slice * mips + mip,
                1,
                offset,
                Some(&mut footprint),
                Some(&mut rows),
                None,
                None,
            )
        };
        // The tiler reads a pitched slice, padding after the last row
        // included, so the mapped buffer must include it.
        let format = footprint.Footprint;
        let pitched = u64::from(format.RowPitch)
            .checked_mul(u64::from(rows))?
            .checked_mul(u64::from(format.Depth))?;
        total = footprint.Offset.checked_add(pitched)?;
        subresources.push(Subresource { mip, slice, footprint, rows });
    }
    if subresources.is_empty() {
        return None;
    }
    let buffer = host.read_back_buffer(total)?;
    for sub in &subresources {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: sub.footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub.slice * mips + sub.mip },
        };
        // SAFETY: an open list; the texture is in the copy-source state.
        unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
    Some(Back {
        buffer,
        subresources,
        layout: target.layout,
        ticket: target.ticket,
        bindings: target.bindings,
        restricted_bindings: target.restricted_bindings,
    })
}

/// The tiled bytes and the tiling plans one landing thread keeps between
/// read-backs (TaynanGT/Vice-Tay PR #166, f0019f2e; here per thread, so the
/// callers stay as they are). Buffers above [`KEPT_MOST`] are not kept.
#[derive(Default)]
struct Scratch {
    pixels: Vec<u8>,
    /// With [`same`]: title memory as it was read, to find what differs.
    before: Vec<u8>,
    tiling: victory_formats::texture::TilingCache,
}

const KEPT_MOST: usize = 16 << 20;

thread_local! {
    static SCRATCH: std::cell::RefCell<Scratch> = std::cell::RefCell::new(Scratch::default());
}

/// Once the list has run, tile its texels back into the same title allocation.
pub(crate) fn land(back: &Back) {
    SCRATCH.with(|scratch| match scratch.try_borrow_mut() {
        Ok(mut scratch) => land_with(back, &mut scratch),
        // (Not reentered; a fresh one if it ever were.)
        Err(_) => land_with(back, &mut Scratch::default()),
    })
}

fn land_with(back: &Back, scratch: &mut Scratch) {
    static STALE: AtomicU64 = AtomicU64::new(0);
    let (at, end) = back.range();
    let _mapping = crate::watch::reading_range(at, end - at);
    let _ticket_guard = TICKETS.lock().unwrap_or_else(|e| e.into_inner());
    if !back.ticket.valid.load(Ordering::Acquire) {
        let skipped = STALE.fetch_add(1, Ordering::Relaxed) + 1;
        if skipped.is_power_of_two() {
            tracing::info!(skipped, "skipping texture readbacks whose title allocation changed");
        }
        return;
    }
    let size = end - at;
    // Every byte is overwritten by the read below (it reads all or fails),
    // so a kept buffer needs no zeroing.
    let mut fresh = Vec::new();
    let tiled: &mut [u8] = if size <= KEPT_MOST {
        if scratch.pixels.len() < size {
            scratch.pixels.resize(size, 0);
        }
        &mut scratch.pixels[..size]
    } else {
        fresh.resize(size, 0);
        &mut fresh
    };
    // Keep title bytes the subresources do not cover.
    if !crate::host::read_into(at as *const u8, tiled) {
        return;
    }
    // (Read once: the switch is live.)
    let only_differing = same();
    let mut before = Vec::new();
    if only_differing {
        before = std::mem::take(&mut scratch.before);
        before.clear();
        before.extend_from_slice(tiled);
    }
    let mut data = std::ptr::null_mut();
    // SAFETY: our read-back buffer, written by the list that has run.
    unsafe {
        if back.buffer.Map(0, None, Some(&mut data)).is_err() || data.is_null() {
            return;
        }
    }
    for &Subresource { mip, slice, footprint, rows } in &back.subresources {
        let f = footprint.Footprint;
        let pitch = f.RowPitch as usize;
        let depth_pitch = pitch * rows as usize;
        let len = depth_pitch * f.Depth as usize;
        // SAFETY: the subresource's part of the mapped buffer.
        let linear = unsafe { std::slice::from_raw_parts(data.cast::<u8>().add(footprint.Offset as usize), len) };
        if let Err(e) = scratch.tiling.tile(&back.layout, tiled, (mip, slice), linear, (pitch, depth_pitch)) {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(?e, mip, slice, "a texture copied back could not be tiled"));
            // SAFETY: mapped above.
            unsafe { back.buffer.Unmap(0, None) };
            return;
        }
    }
    // SAFETY: mapped above.
    unsafe { back.buffer.Unmap(0, None) };
    // With `same`: only from the first to the last byte that differs from
    // title memory as it was read, and nothing when none does.
    let (from, to) = if only_differing { differing(&before, tiled).unwrap_or((0, 0)) } else { (0, size) };
    if size <= KEPT_MOST {
        scratch.before = before;
    }
    if to > from {
        crate::host::copy_mapped((at + from) as *mut u8, tiled[from..].as_ptr(), to - from, true);
    }
    if only_differing {
        PUT.fetch_add((to - from) as u64, Ordering::Relaxed);
        if to == from {
            SAME.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut landed = LANDED.lock().unwrap_or_else(|e| e.into_inner());
    let copied = back.subresources.len() as u64;
    let every = u64::from(back.layout.desc.mips.max(1)) * u64::from(slices(&back.layout));
    landed.copies += 1;
    landed.bindings += back.bindings;
    landed.restricted_bindings += back.restricted_bindings;
    landed.copied_subresources += copied;
    landed.skipped_subresources += every.saturating_sub(copied);
    if landed.copies == 1 || landed.copies.is_multiple_of(128) {
        tracing::info!(
            copied = landed.copies,
            bytes = size,
            bindings = landed.bindings,
            restricted_bindings = landed.restricted_bindings,
            copied_subresources = landed.copied_subresources,
            skipped_subresources = landed.skipped_subresources,
            "texture readback landed"
        );
        if only_differing {
            let (put, unchanged) = (PUT.load(Ordering::Relaxed), SAME.load(Ordering::Relaxed));
            tracing::info!(unchanged, put_mb = put as f64 / 1e6, "texture readbacks put only the differing bytes (VICTORY_TEXBACK_SAME=1)");
        }
    }
}

/// Bytes put into title memory, and landings that put none ([`same`]).
static PUT: AtomicU64 = AtomicU64::new(0);
static SAME: AtomicU64 = AtomicU64::new(0);

/// Whether a landing puts only the bytes that differ from title memory
/// (`VICTORY_TEXBACK_SAME`, live switch `texback_same`, off by default: all,
/// as before). After trustno1-coder/VIctory-NVIDIA#1714 (101Leafy).
fn same() -> bool {
    crate::perf::texback_same()
}

/// The first byte at which `a` and `b` (of one length) differ and the end of
/// the last that does, or `None` if they are equal.
fn differing(a: &[u8], b: &[u8]) -> Option<(usize, usize)> {
    const BLOCK: usize = 4096;
    debug_assert_eq!(a.len(), b.len());
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let first = a
        .chunks(BLOCK)
        .zip(b.chunks(BLOCK))
        .position(|(x, y)| x != y)
        .map(|c| c * BLOCK + a[c * BLOCK..].iter().zip(&b[c * BLOCK..]).position(|(x, y)| x != y).unwrap_or(0))?;
    let last = a[first..]
        .rchunks(BLOCK)
        .zip(b[first..].rchunks(BLOCK))
        .position(|(x, y)| x != y)
        .map(|c| {
            let end = n - c * BLOCK;
            end - a[first..end].iter().zip(&b[first..end]).rev().position(|(x, y)| x != y).unwrap_or(0)
        })
        .unwrap_or(first + 1);
    Some((first, last))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differing_finds_the_first_and_the_end_of_the_last_changed_byte() {
        let a = vec![7u8; 10_000];
        assert_eq!(differing(&a, &a), None);
        assert_eq!(differing(&[], &[]), None);
        for (i, j) in [(0, 9_999), (5, 5), (4095, 4096), (4096, 8191), (3, 9_000), (9_999, 9_999), (8192, 8192)] {
            let mut b = a.clone();
            b[i] ^= 1;
            b[j] ^= 1;
            // Equal places (i == j) flip the byte twice: no difference.
            if i == j {
                assert_eq!(differing(&a, &b), None);
                continue;
            }
            let (from, to) = differing(&a, &b).unwrap();
            assert_eq!((from, to), (i.min(j), i.max(j) + 1), "{i} {j}");
        }
        let mut b = a.clone();
        b[1234] = 0;
        assert_eq!(differing(&a, &b), Some((1234, 1235)));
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

    fn view(dimension: D3D12_UAV_DIMENSION, mip: u32, first: u32, count: u32, plane: u32) -> D3D12_UNORDERED_ACCESS_VIEW_DESC {
        let mut desc = D3D12_UNORDERED_ACCESS_VIEW_DESC { ViewDimension: dimension, ..Default::default() };
        if dimension == D3D12_UAV_DIMENSION_TEXTURE2D {
            desc.Anonymous.Texture2D = D3D12_TEX2D_UAV { MipSlice: mip, PlaneSlice: plane };
        } else {
            desc.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                MipSlice: mip,
                FirstArraySlice: first,
                ArraySize: count,
                PlaneSlice: plane,
            };
        }
        desc
    }

    #[test]
    fn a_texback_view_exposes_its_mip_and_slices() {
        use Exposed::*;
        // The default view: mip 0 of every slice.
        assert_eq!(exposed(None, 3, 4), Part { mip: 0, first: 0, end: 4 });
        // A 2D view of an array texture: its slice 0.
        let v = view(D3D12_UAV_DIMENSION_TEXTURE2D, 1, 0, 0, 0);
        assert_eq!(exposed(Some(&v), 3, 4), Part { mip: 1, first: 0, end: 1 });
        let v = view(D3D12_UAV_DIMENSION_TEXTURE2DARRAY, 2, 2, u32::MAX, 0);
        assert_eq!(exposed(Some(&v), 3, 4), Part { mip: 2, first: 2, end: 4 });
        let v = view(D3D12_UAV_DIMENSION_TEXTURE2DARRAY, 0, 1, 2, 0);
        assert_eq!(exposed(Some(&v), 3, 4), Part { mip: 0, first: 1, end: 3 });
        // Outside the texture, or another plane.
        for v in [
            view(D3D12_UAV_DIMENSION_TEXTURE2D, 3, 0, 0, 0),
            view(D3D12_UAV_DIMENSION_TEXTURE2D, 0, 0, 0, 1),
            view(D3D12_UAV_DIMENSION_TEXTURE2DARRAY, 0, 3, 2, 0),
            view(D3D12_UAV_DIMENSION_TEXTURE2DARRAY, 0, 4, u32::MAX, 0),
            view(D3D12_UAV_DIMENSION_TEXTURE2DARRAY, 0, 1, 0, 0),
        ] {
            assert_eq!(exposed(Some(&v), 3, 4), Nothing);
        }
        // A view of another kind: all of it.
        let v = D3D12_UNORDERED_ACCESS_VIEW_DESC { ViewDimension: D3D12_UAV_DIMENSION_TEXTURE3D, ..Default::default() };
        assert_eq!(exposed(Some(&v), 3, 4), All);
    }
}
