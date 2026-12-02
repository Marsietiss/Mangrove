//! `VICTORY_COPY_DEST_KEEP` (on by default since dev.23, `=0` turns it off,
//! and then nothing here runs): a texture the title fills by a copy on the
//! card keeps what the card wrote. Ported from Xeltax/VIcky 3f398f6e and
//! a125ffce, which turned it on there after shirt decals came out clean in 4
//! of 4 runs against 2-3 of 9 (and dev.21-best ran it on: shirt OK, 47.35
//! ms/frame).
//!
//! The title makes some textures by `CopyTextureRegion` from a texture the
//! card wrote (its decal bakes: block-compressed 256 and 512 textures, a copy
//! per level). Title memory never holds those texels: on the console the copy
//! writes the memory, here it writes the host copy alone. An upload of title
//! memory into such a texture puts there whatever the memory held before
//! (another texture, of another format).
//!
//! `crate::texture::upload` already refuses a texture a copy wrote
//! (`crate::texture::host_wrote`), but it asks when the upload is *recorded*,
//! and the mark is set when the copy is *recorded*. The card runs lists in
//! the order they are submitted. The texture pass records a due slot's upload
//! into the list that has the frame's pass, the title records its copy into
//! another list a moment later, and submits that one first: the upload then
//! lands over the copy, and no later upload or copy mends it (uploads are
//! refused from then on, and the title copies once).
//!
//! Three parts, all behind the one switch:
//!
//! - **(a) at the recording**: as before, counted here ([`refused`]).
//! - **(a) the order** ([`Race`]): an upload recorded and not submitted yet is
//!   counted per texture ([`upload_recorded`]). A copy into a texture that
//!   has one ([`copied`]) also copies the level written into a buffer of
//!   ours, in the title's list, right after the title's copy. When an upload
//!   recorded before the copy is submitted after the copy's list, the upload
//!   lands over the copy: the next list that picks textures from the heap
//!   copies the kept levels back ([`restore_due`]). Draws of the list that
//!   held the late upload, and of lists submitted before the one that
//!   restores, still sample title memory: a frame, about.
//! - **(b) another object over the same memory** ([`from_card`]): a texture
//!   whose memory begins inside a copy destination's, while title memory
//!   there is byte for byte what it was at the copy ([`print`]: nothing but
//!   the card wrote since). Same start and same shape: its bytes are taken
//!   from the destination's host copy by a copy on the card, and no upload is
//!   made. Any other shape or start is left as it was (uploaded from title
//!   memory) and counted: that needs the levels tiled and detiled between the
//!   two layouts, which is not done here. Memory the title wrote since the
//!   copy is the title's again: uploaded as before.
//!
//! A texture leaves the tables here before its host copy is taken at its
//! release ([`forget`], first thing in `Drop for Resource`), and the copies
//! that name a texture by its address are recorded under the table's lock.
//! shortcut: (b) asks only the nearest copy destination that begins at or
//! before the texture.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;

/// Whether `VICTORY_COPY_DEST_KEEP` leaves it on: on unless `0`. Pure, for
/// testing.
pub(crate) fn parse_on(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// On unless `VICTORY_COPY_DEST_KEEP=0`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_on(std::env::var("VICTORY_COPY_DEST_KEEP").ok().as_deref());
        if on {
            tracing::info!(
                "a texture the title fills by a copy on the card keeps the card's bytes: an upload that lands over the \
                 copy is undone from a kept copy of the levels, and a texture made over the same memory in the same shape \
                 takes its bytes from the card (VICTORY_COPY_DEST_KEEP, on by default; =0 turns it off)"
            );
        } else {
            tracing::info!("copy destinations are not kept (VICTORY_COPY_DEST_KEEP=0)");
        }
        on
    })
}

/// Where the uploads and the card's copies of one texture stand. Pure, for
/// testing; every change is made under the table's lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Race {
    /// Uploads recorded in lists not submitted (and not reset) yet.
    pub(crate) pending: u32,
    /// Levels (subresources, a bit each) a kept copy is recorded for.
    pub(crate) saved: u64,
    /// Of them, those whose list was submitted: the buffer holds them when
    /// any list submitted from now on runs.
    pub(crate) landed: u64,
    /// An upload was submitted after a kept copy: the host copy holds title
    /// memory until the kept levels are copied back.
    pub(crate) clobbered: bool,
}

impl Race {
    /// An upload is about to be recorded: false if it must not be (the card
    /// copied into the texture, `host_wrote`), else it is counted.
    pub(crate) fn upload_recorded(&mut self, host_wrote: bool) -> bool {
        if host_wrote {
            return false;
        }
        self.pending += 1;
        true
    }

    /// The title's copy into the texture is recorded: whether the level it
    /// wrote is also kept (an upload may still land after it, or levels are
    /// kept already and must stay what the card last wrote).
    pub(crate) fn keep_wanted(&self) -> bool {
        self.pending > 0 || self.saved != 0
    }

    /// The kept copy of `levels` is recorded.
    pub(crate) fn kept(&mut self, levels: u64) {
        self.saved |= levels;
    }

    /// The list that keeps `levels` was submitted.
    pub(crate) fn kept_submitted(&mut self, levels: u64) {
        self.landed |= levels & self.saved;
    }

    /// A list that holds an upload was submitted: whether the upload lands
    /// over a copy (a kept copy's list went before it), which is to be
    /// undone.
    pub(crate) fn upload_submitted(&mut self) -> bool {
        self.pending = self.pending.saturating_sub(1);
        if self.landed != 0 {
            self.clobbered = true;
        }
        self.clobbered
    }

    /// A list that holds an upload was reset without having been submitted.
    pub(crate) fn upload_dropped(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }

    /// The levels to copy back now (none: nothing to undo).
    pub(crate) fn restore_wanted(&self) -> u64 {
        if self.clobbered { self.landed } else { 0 }
    }

    /// A list that copies `levels` back was submitted: whether that undid
    /// it all (false: levels kept since are still to be copied back).
    pub(crate) fn restored(&mut self, levels: u64) -> bool {
        if levels & self.landed == self.landed {
            self.clobbered = false;
        }
        !self.clobbered
    }

    /// Nothing more can go wrong: no upload is on its way and nothing is to
    /// be undone. The kept levels can go.
    pub(crate) fn idle(&self) -> bool {
        self.pending == 0 && !self.clobbered
    }
}

/// What (b) does with a texture whose memory begins inside a copy
/// destination's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Alias {
    /// Title memory changed since the copy: the title's bytes, uploaded as
    /// before.
    Titles,
    /// Its bytes are the destination's: copied from it on the card.
    FromCard,
    /// The card has its bytes in another shape: left as it was (uploaded).
    Left,
}

/// (b)'s decision: `unchanged` is whether title memory of the destination is
/// what it was at the copy, `same_start` and `same_shape` whether the texture
/// begins where the destination does, with its size, levels, layers and
/// format. Pure, for testing.
pub(crate) fn alias_verdict(unchanged: bool, same_start: bool, same_shape: bool) -> Alias {
    match (unchanged, same_start && same_shape) {
        (false, _) => Alias::Titles,
        (true, true) => Alias::FromCard,
        (true, false) => Alias::Left,
    }
}

/// The most levels times layers kept (a bit each in [`Race::saved`]).
const PARTS_MOST: u32 = 64;

/// The buffer the levels of a copy destination are kept in, for host
/// texture `texture`: each level and layer as the host lays it out for a
/// copy.
struct Keep {
    buffer: ID3D12Resource,
    parts: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    /// The host texture's address (told apart from a copy made anew).
    texture: usize,
}

// SAFETY: a device-local buffer only lists record copies with.
unsafe impl Send for Keep {}
// SAFETY: as above.
unsafe impl Sync for Keep {}

impl Keep {
    fn make(texture: &ID3D12Resource) -> Option<Arc<Keep>> {
        let host = crate::host::host()?;
        // SAFETY: a live texture.
        let d = unsafe { texture.GetDesc() };
        let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
        let parts = u32::from(d.MipLevels) * layers;
        if parts == 0 || parts > PARTS_MOST {
            return None;
        }
        let mut rows = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize];
        let mut bytes = 0u64;
        // SAFETY: a plain query; the out pointers hold `parts` layouts.
        unsafe {
            host.device
                .GetCopyableFootprints(&d, 0, parts, 0, Some(rows.as_mut_ptr()), None, None, Some(&mut bytes));
        }
        if bytes == 0 {
            return None;
        }
        let buffer = host.uav_buffer(bytes)?;
        crate::host::name(&buffer, || format!("kept copy {}x{} f{}", d.Width, d.Height, d.Format.0));
        Some(Arc::new(Keep { buffer, parts: rows, texture: texture.as_raw() as usize }))
    }

    fn rows(&self, part: usize) -> D3D12_TEXTURE_COPY_LOCATION {
        D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&self.buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: self.parts[part] },
        }
    }

    /// Records the copies of `levels` into the buffer (`keep`) or back from
    /// it; the texture is in the matching copy state already.
    fn record(&self, list: &HostList, texture: &ID3D12Resource, levels: u64, keep: bool) {
        let sub = |part: usize| D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: part as u32 },
        };
        let (common, used) = (
            D3D12_RESOURCE_STATE_COMMON,
            if keep { D3D12_RESOURCE_STATE_COPY_DEST } else { D3D12_RESOURCE_STATE_COPY_SOURCE },
        );
        // SAFETY: an open list and live resources; the buffer is as big as
        // the footprints and rests in the common state between lists.
        unsafe {
            list.list.ResourceBarrier(&[crate::host::transition(&self.buffer, common, used)]);
            for part in (0..self.parts.len()).filter(|&p| levels & (1u64 << p) != 0) {
                if keep {
                    list.list.CopyTextureRegion(&self.rows(part), 0, 0, 0, &sub(part), None);
                } else {
                    list.list.CopyTextureRegion(&sub(part), 0, 0, 0, &self.rows(part), None);
                }
            }
            list.list.ResourceBarrier(&[crate::host::transition(&self.buffer, used, common)]);
        }
        list.keep(&self.buffer);
    }
}

/// A title texture with an upload on its way or levels kept.
struct Entry {
    /// Told apart from a later texture at the same address.
    id: u64,
    race: Race,
    keep: Option<Arc<Keep>>,
}

static RACES: LazyLock<Mutex<HashMap<usize, Entry>>> = LazyLock::new(Mutex::default);
/// Textures whose kept levels are to be copied back ([`restore_due`]).
static DUE: Mutex<Vec<(usize, u64)>> = Mutex::new(Vec::new());
static DUE_COUNT: AtomicU64 = AtomicU64::new(0);
static IDS: AtomicU64 = AtomicU64::new(1);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Since the start ([`line`]).
#[derive(Clone, Copy)]
enum N {
    /// Uploads refused at their recording: the card copied into the texture.
    Refused,
    /// Textures that had an upload on its way at a copy (levels kept).
    Raced,
    /// Levels kept.
    Kept,
    /// Uploads that landed over a copy.
    Clobbered,
    /// Copies back recorded.
    Restored,
    /// A raced texture whose levels could not be kept.
    Unkept,
    /// (b): copies from the card into a texture over the same memory.
    FromCard,
    /// (b): cases left as they were.
    Left,
    /// (b): uploads let through, title memory written since the copy.
    Titles,
    /// (b): uploads not made, the texture holds the card's bytes already.
    Current,
}

static COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

fn count(n: N) {
    COUNTS[n as usize].fetch_add(1, Relaxed);
}

/// (a) at the recording: an upload of title memory into a texture the card
/// copied into was refused (`crate::texture::upload`).
pub(crate) fn refused() {
    count(N::Refused);
}

fn due(key: usize, id: u64) {
    lock(&DUE).push((key, id));
    DUE_COUNT.fetch_add(1, Relaxed);
}

/// Lets an entry go once nothing more can go wrong with it.
fn settle(races: &mut HashMap<usize, Entry>, key: usize) {
    if races.get(&key).is_some_and(|e| e.race.idle()) {
        races.remove(&key);
    }
}

/// An upload recorded in a list: told when the list is submitted
/// ([`Pending::submitted`]), or dropped with the list's steps at its reset.
pub(crate) struct Pending {
    key: usize,
    id: u64,
    ran: AtomicBool,
}

impl Pending {
    /// The list was submitted.
    pub(crate) fn submitted(&self) {
        if self.ran.swap(true, Relaxed) {
            return;
        }
        let mut races = lock(&RACES);
        let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id) else {
            return;
        };
        let was = e.race.clobbered;
        if e.race.upload_submitted() && e.keep.is_some() {
            count(N::Clobbered);
            if !was {
                due(self.key, self.id);
            }
        }
        settle(&mut races, self.key);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if *self.ran.get_mut() {
            return;
        }
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id) {
            e.race.upload_dropped();
        }
        settle(&mut races, self.key);
    }
}

/// (a): `crate::texture::upload_from` is about to record an upload of
/// title memory into `resource`. `None` if it must not (the card copied into
/// it; counted), else what the list's submission tells.
pub(crate) fn upload_recorded(resource: This) -> Option<Arc<Pending>> {
    let key = resource as usize;
    let mut races = lock(&RACES);
    // Under the table's lock: the copy marks the texture first and asks the
    // table after, so one of the two sees the other.
    let wrote = crate::texture::host_wrote(key);
    let e = races.entry(key).or_insert_with(|| Entry { id: IDS.fetch_add(1, Relaxed), race: Race::default(), keep: None });
    let (recorded, id) = (e.race.upload_recorded(wrote), e.id);
    if !recorded {
        settle(&mut races, key);
        drop(races);
        count(N::Refused);
        return None;
    }
    Some(Arc::new(Pending { key, id, ran: AtomicBool::new(false) }))
}

/// The title's copy into `resource` (host copy `texture`, a texture the
/// title fills) is recorded in `list`, into subresource `part` or into all
/// (`None`); the mark is set (`crate::texture::host_written`) and the
/// texture is in the copy destination state. Keeps the levels written if an
/// upload may still land over them, and notes the copy for (b).
pub(crate) fn copied(list: &HostList, resource: This, texture: &ID3D12Resource, part: Option<u32>) {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    note_copy(resource);
    let key = resource as usize;
    let (keep, id, levels) = {
        let mut races = lock(&RACES);
        let Some(e) = races.get_mut(&key) else {
            return;
        };
        if !e.race.keep_wanted() {
            return;
        }
        // A host copy made anew since: what was kept is of the old one.
        if e.keep.as_ref().is_some_and(|k| k.texture != texture.as_raw() as usize) {
            e.keep = None;
            e.race.saved = 0;
            e.race.landed = 0;
            e.race.clobbered = false;
        }
        if e.keep.is_none() {
            e.keep = Keep::make(texture);
            count(if e.keep.is_some() { N::Raced } else { N::Unkept });
        }
        let Some(keep) = e.keep.clone() else {
            return;
        };
        let all = if keep.parts.len() >= 64 { u64::MAX } else { (1u64 << keep.parts.len()) - 1 };
        let levels = match part {
            Some(p) if (p as usize) < keep.parts.len() => 1u64 << p,
            Some(_) => return,
            None => all,
        };
        e.race.kept(levels);
        (keep, e.id, levels)
    };
    COUNTS[N::Kept as usize].fetch_add(u64::from(levels.count_ones()), Relaxed);
    crate::list::ensure_state(list, resource, COPY_SOURCE);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("kept copy of {resource:?} levels {levels:#x}"));
    keep.record(list, texture, levels, true);
    crate::list::ensure_state(list, resource, COPY_DEST);
    list.defer_host(move || {
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&key).filter(|e| e.id == id) {
            e.race.kept_submitted(levels);
        }
    });
}

/// A copy back recorded in a list: told when the list is submitted, asked
/// for again if the list is reset without that.
struct Restore {
    key: usize,
    id: u64,
    levels: u64,
    ran: AtomicBool,
}

impl Restore {
    fn submitted(&self) {
        if self.ran.swap(true, Relaxed) {
            return;
        }
        let mut races = lock(&RACES);
        if let Some(e) = races.get_mut(&self.key).filter(|e| e.id == self.id)
            && !e.race.restored(self.levels)
        {
            due(self.key, self.id);
        }
        settle(&mut races, self.key);
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        if !*self.ran.get_mut() && lock(&RACES).get(&self.key).is_some_and(|e| e.id == self.id && e.race.clobbered) {
            due(self.key, self.id);
        }
    }
}

/// (a) the order: `list`, which is being recorded (so submitted after every
/// list whose submission asked for this), copies the kept levels back into
/// the textures an upload landed over. Once per list that picks textures
/// from the heap (`crate::draw`).
pub(crate) fn restore_due(list: &HostList) {
    const COPY_DEST: u32 = 0x400;
    const SHADER_RESOURCE: u32 = 0x40 | 0x80;
    if DUE_COUNT.load(Relaxed) == 0 {
        return;
    }
    let due = std::mem::take(&mut *lock(&DUE));
    DUE_COUNT.fetch_sub(due.len() as u64, Relaxed);
    let mut restores = Vec::new();
    for (key, id) in due {
        {
            // Under the table's lock to the end of the recording: the
            // texture leaves the table before it is freed ([`forget`]).
            let mut races = lock(&RACES);
            let found = races.get(&key).filter(|e| e.id == id).and_then(|e| {
                let levels = e.race.restore_wanted();
                e.keep.clone().filter(|_| levels != 0).map(|k| (k, levels))
            });
            // The host copy the levels were kept from, still: else there
            // is nothing to put back (a copy made anew is the title's).
            let live = found.as_ref().is_some_and(|(k, _)| {
                crate::resource::made_copy(key as This).is_some_and(|c| c.texture.as_raw() as usize == k.texture)
            });
            if !live {
                if let Some(e) = races.get_mut(&key).filter(|e| e.id == id) {
                    e.race.clobbered = false;
                }
                settle(&mut races, key);
            }
            let Some((keep, levels)) = found.filter(|_| live) else {
                continue;
            };
            let Some(texture) = crate::resource::host_resource(key as This) else {
                continue;
            };
            count(N::Restored);
            crate::list::ensure_state(list, key as This, COPY_DEST);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("kept levels {levels:#x} copied back into {key:#x}"));
            keep.record(list, texture, levels, false);
            crate::list::ensure_state(list, key as This, SHADER_RESOURCE);
            restores.push(Restore { key, id, levels, ran: AtomicBool::new(false) });
        }
    }
    for restore in restores {
        list.defer_host(move || restore.submitted());
    }
}

/// A copy destination the title fills, by the start of its title memory.
#[derive(Clone, Copy)]
struct Copied {
    bytes: u64,
    resource: usize,
    /// Description words 4, 6, 7 and 8 (width, height, layers and levels,
    /// format).
    shape: [u32; 4],
    /// [`print`] of its title memory when the frame's first copy was noted.
    print: u64,
    frame: u64,
    /// Counts its copies.
    serial: u64,
}

static COPIED: Mutex<BTreeMap<u64, Copied>> = Mutex::new(BTreeMap::new());
static COPIED_COUNT: AtomicU64 = AtomicU64::new(0);

/// What (b) last found for a texture: the destination and the copy
/// ([`Copied::serial`]) it was judged against, whether its bytes were taken
/// from the card, and the frame of the judgement.
#[derive(Clone, Copy)]
struct From {
    source: usize,
    serial: u64,
    from_card: bool,
    frame: u64,
}

static FROM: LazyLock<Mutex<HashMap<usize, From>>> = LazyLock::new(Mutex::default);

/// A judgement of (b) stands for this many frames before title memory is
/// read again.
const JUDGED_FRAMES: u64 = 30;
/// The most bytes of a destination's title memory [`print`] reads.
const PRINT_MOST: u64 = 32 << 20;

/// A print of all of `bytes` (never 0). Pure, for testing.
pub(crate) fn print_of(parts: &[&[u8]]) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"vicky-copy-dest-keep");
    for p in parts {
        hasher.update(p);
    }
    let mut first = [0u8; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    u64::from_le_bytes(first) | 1
}

/// [`print_of`] of title memory `[at, at + len)`, pages not there as zeros.
fn print(at: u64, len: u64) -> u64 {
    // A copy run's own keep check (R0's reader kind, R1's exemption).
    let _kind = crate::readcensus::with_kind(crate::readcensus::Kind::CopyRun);
    const WINDOW: usize = 64 << 10;
    let mut read = vec![0u8; len as usize];
    let mut from = 0;
    while from < read.len() {
        let bytes = WINDOW.min(read.len() - from);
        crate::host::copy_mapped(read[from..].as_mut_ptr(), (at as usize + from) as *const u8, bytes, false);
        from += bytes;
    }
    print_of(&[&read])
}

/// The start, bytes and shape of title texture `resource`'s memory.
fn memory_of(resource: This) -> Option<(u64, u64, [u32; 4])> {
    let (at, desc) = crate::resource::texture_memory(resource)?;
    // SAFETY: 56 bytes in the description's layout.
    let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
    let bytes = crate::resource::placed_bytes(&words)?;
    (!at.is_null() && bytes > 0).then_some((at as u64, bytes, [words[4], words[6], words[7], words[8]]))
}

/// (b): the card copied into `resource`, a texture the title fills. Its
/// title memory is printed at the frame's first copy.
fn note_copy(resource: This) {
    let Some((at, bytes, shape)) = memory_of(resource) else {
        return;
    };
    if bytes > PRINT_MOST {
        return;
    }
    let frame = crate::frame::current();
    let key = resource as usize;
    {
        let mut copied = lock(&COPIED);
        if let Some(c) = copied.get_mut(&at).filter(|c| c.resource == key && c.frame == frame) {
            c.serial += 1;
            return;
        }
    }
    let print = print(at, bytes);
    let mut copied = lock(&COPIED);
    let serial = copied.get(&at).filter(|c| c.resource == key).map_or(1, |c| c.serial + 1);
    if copied.insert(at, Copied { bytes, resource: key, shape, print, frame, serial }).is_none() {
        COPIED_COUNT.fetch_add(1, Relaxed);
    }
}

/// (b): `crate::texture::upload_from` is about to upload title memory into
/// `resource` (host copy `texture`), which the card did not copy into.
/// `Some` if no upload is to be made: the texture begins a copy
/// destination's memory in its shape while title memory is what it was at
/// the copy, and holds the destination's bytes (`true`: the copy from the
/// card is recorded in `list` now, the texture left in the copy destination
/// state; `false`: it has them already).
pub(crate) fn from_card(list: &HostList, resource: This, texture: &ID3D12Resource) -> Option<bool> {
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    if COPIED_COUNT.load(Relaxed) == 0 {
        return None;
    }
    let key = resource as usize;
    let (at, _, shape) = memory_of(resource)?;
    let (start, c) = {
        let copied = lock(&COPIED);
        copied
            .range(..=at)
            .next_back()
            .filter(|(start, c)| c.resource != key && at < (**start).saturating_add(c.bytes))
            .map(|(start, c)| (*start, *c))?
    };
    let frame = crate::frame::current();
    let before = lock(&FROM).get(&key).copied().filter(|f| f.source == c.resource && f.serial == c.serial);
    if let Some(f) = before
        && frame < f.frame + JUDGED_FRAMES
    {
        if f.from_card {
            count(N::Current);
        }
        return f.from_card.then_some(false);
    }
    let verdict = alias_verdict(print(start, c.bytes) == c.print, at == start, shape == c.shape);
    let judged = |from_card: bool| {
        lock(&FROM).insert(key, From { source: c.resource, serial: c.serial, from_card, frame });
    };
    match verdict {
        Alias::Titles => {
            // The destination's memory is the title's again: no longer
            // asked about until the card copies into it once more.
            let mut copied = lock(&COPIED);
            if copied.get(&start).is_some_and(|now| now.resource == c.resource && now.serial == c.serial) {
                copied.remove(&start);
                COPIED_COUNT.fetch_sub(1, Relaxed);
            }
            drop(copied);
            lock(&FROM).remove(&key);
            count(N::Titles);
            None
        }
        Alias::Left => {
            if before.is_none() {
                count(N::Left);
            }
            judged(false);
            None
        }
        Alias::FromCard => {
            if before.is_some_and(|f| f.from_card) {
                judged(true);
                count(N::Current);
                return Some(false);
            }
            // Under the table's lock: the destination leaves it before it
            // is freed ([`forget`]).
            let copied = lock(&COPIED);
            let live = copied.get(&start).is_some_and(|now| now.resource == c.resource);
            // (Its host copy as it is: none is made for this.)
            let from = live.then(|| crate::resource::made_copy(c.resource as This)).flatten();
            // SAFETY: live textures.
            let alike = from.as_ref().is_some_and(|from| unsafe {
                let (a, b) = (from.texture.GetDesc(), texture.GetDesc());
                from.texture.as_raw() != texture.as_raw()
                    && (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count)
                        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count)
            });
            let Some(from) = from.filter(|_| alike) else {
                drop(copied);
                if before.is_none() {
                    count(N::Left);
                }
                judged(false);
                return None;
            };
            crate::list::ensure_state(list, c.resource as This, COPY_SOURCE);
            crate::list::ensure_state(list, resource, COPY_DEST);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("copy from the card: {:#x} into {resource:?} over the same memory", c.resource));
            // SAFETY: an open list and live textures of one description.
            unsafe { list.list.CopyResource(texture, &from.texture) };
            drop(copied);
            judged(true);
            count(N::FromCard);
            Some(true)
        }
    }
}

/// The title released `resource`.
pub(crate) fn forget(resource: usize) {
    if !on() {
        return;
    }
    lock(&RACES).remove(&resource);
    {
        let mut copied = lock(&COPIED);
        let before = copied.len();
        copied.retain(|_, c| c.resource != resource);
        COPIED_COUNT.fetch_sub((before - copied.len()) as u64, Relaxed);
    }
    lock(&FROM).retain(|key, f| *key != resource && f.source != resource);
}

/// With the frame-rate lines (`crate::host`), with the switch on.
pub(crate) fn line() {
    if !on() {
        return;
    }
    let [refused, raced, kept, clobbered, restored, unkept, from_card, left, titles, current] =
        COUNTS.each_ref().map(|c| c.load(Relaxed));
    tracing::info!(
        "copy destinations kept (VICTORY_COPY_DEST_KEEP), since the start: (a) {refused} uploads of title memory refused \
         into textures the card copied into; {raced} textures had an upload on its way at a copy ({kept} levels kept, \
         {unkept} could not be kept), {clobbered} uploads landed over a copy, {restored} copies back; (b) {from_card} \
         copies from the card into a texture over the same memory ({current} uploads not made after them), {left} left \
         as they were (another shape or start), {titles} uploaded as before (title memory written since the copy); now \
         {} textures watched, {} copy destinations known",
        lock(&RACES).len(),
        COPIED_COUNT.load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::{Alias, Race, alias_verdict, parse_on, print_of};

    /// On unless turned off by `0`.
    #[test]
    fn the_switch_is_on_by_default() {
        assert!(parse_on(None));
        assert!(parse_on(Some("")));
        assert!(parse_on(Some("1")));
        assert!(parse_on(Some(" 1 ")));
        assert!(!parse_on(Some("0")));
        assert!(!parse_on(Some(" 0 ")));
    }

    /// (a) at the recording: no upload into a texture the card copied
    /// into, and none is counted as on its way.
    #[test]
    fn an_upload_into_a_copy_destination_is_refused() {
        let mut r = Race::default();
        assert!(!r.upload_recorded(true));
        assert_eq!(r, Race::default());
        assert!(r.idle());
        assert!(r.upload_recorded(false));
        assert_eq!(r.pending, 1);
        assert!(!r.idle());
    }

    /// With no upload on its way a copy keeps nothing: every later upload
    /// is refused at its recording.
    #[test]
    fn a_copy_with_no_upload_on_its_way_keeps_nothing() {
        let r = Race::default();
        assert!(!r.keep_wanted());
        assert_eq!(r.restore_wanted(), 0);
    }

    /// The broken order: the upload is recorded first and submitted after
    /// the copy's list. It lands over the copy; the kept levels are copied
    /// back, and then nothing is left to watch.
    #[test]
    fn an_upload_submitted_after_the_copy_is_undone() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        // The title's copies, a level each, in another list.
        for level in 0..9 {
            assert!(r.keep_wanted());
            r.kept(1 << level);
        }
        assert_eq!(r.restore_wanted(), 0, "nothing landed yet");
        r.kept_submitted(0x1ff);
        assert_eq!(r.restore_wanted(), 0, "the copy alone is no fault");
        assert!(r.upload_submitted(), "the upload lands over the copy");
        assert_eq!(r.restore_wanted(), 0x1ff);
        assert!(!r.idle());
        assert!(r.restored(0x1ff));
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
    }

    /// The clean order: the upload's list is submitted before the copy's.
    /// Nothing is undone.
    #[test]
    fn an_upload_submitted_before_the_copy_is_no_fault() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        assert!(r.keep_wanted());
        r.kept(1);
        assert!(!r.upload_submitted(), "the copy's list has not gone yet");
        r.kept_submitted(1);
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
        // Levels are kept already: a later copy keeps its level too.
        assert!(r.keep_wanted());
    }

    /// A list reset without having been submitted uploads nothing.
    #[test]
    fn a_dropped_upload_is_no_fault() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        r.kept(3);
        r.kept_submitted(3);
        r.upload_dropped();
        assert_eq!(r.restore_wanted(), 0);
        assert!(r.idle());
    }

    /// Two uploads on their way: each one that lands after the copy asks
    /// for the levels again, and a copy back that misses levels kept since
    /// does not settle it.
    #[test]
    fn every_late_upload_is_undone_and_only_whole_copies_back_settle() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        assert!(r.upload_recorded(false));
        r.kept(1);
        r.kept_submitted(1);
        assert!(r.upload_submitted());
        // A second level is kept and lands before the copy back does.
        r.kept(2);
        r.kept_submitted(2);
        assert!(!r.restored(1), "level 1 is still to be copied back");
        assert_eq!(r.restore_wanted(), 3);
        assert!(r.restored(3));
        assert!(!r.idle(), "one upload is still on its way");
        assert!(r.upload_submitted());
        assert_eq!(r.restore_wanted(), 3);
        assert!(r.restored(3));
        assert!(r.idle());
    }

    /// Levels never recorded as kept do not count as landed.
    #[test]
    fn only_kept_levels_land() {
        let mut r = Race::default();
        assert!(r.upload_recorded(false));
        r.kept(0b01);
        r.kept_submitted(0b11);
        assert_eq!(r.landed, 0b01);
    }

    /// (b): the card's bytes only while title memory is what it was at the
    /// copy, and by a copy only for the same start and shape.
    #[test]
    fn another_object_takes_the_cards_bytes_only_in_the_same_shape() {
        assert_eq!(alias_verdict(true, true, true), Alias::FromCard);
        assert_eq!(alias_verdict(true, true, false), Alias::Left);
        assert_eq!(alias_verdict(true, false, true), Alias::Left);
        assert_eq!(alias_verdict(true, false, false), Alias::Left);
        for (start, shape) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(alias_verdict(false, start, shape), Alias::Titles, "the title wrote since: its bytes");
        }
    }

    /// The print: never 0, of all the bytes, the same however they are cut.
    #[test]
    fn the_print_is_of_every_byte() {
        let a = vec![7u8; 200_000];
        let mut b = a.clone();
        b[150_000] = 8;
        assert_ne!(print_of(&[&a]), 0);
        assert_ne!(print_of(&[&a]), print_of(&[&b]));
        assert_eq!(print_of(&[&a[..70_000], &a[70_000..]]), print_of(&[&a]));
        assert_eq!(print_of(&[]) & 1, 1);
    }
}
