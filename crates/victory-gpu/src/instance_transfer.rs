//! A bounded audit of an ordinary owned upload; no state from this module enters scene admission.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::Win32::Graphics::Direct3D12::ID3D12CommandList;
#[path = "instance_transfer_words.rs"]
pub(crate) mod words;
use words::Words;
static LIVE: AtomicBool = AtomicBool::new(false);
fn enabled() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var("VICTORY_NATIVE_INSTANCE_TRANSFER").as_deref() == Ok("1"))
}
victory_core::launch_var!("VICTORY_NATIVE_INSTANCE_TRANSFER", "0", "A bounded audit of an ordinary owned instance upload (1; off: none)");
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    arm: u64,
    frame: u64,
    epoch: u64,
    list: usize,
    id: u64,
    native: usize,
    off: usize,
}
struct Slot {
    k: Key,
    title: usize,
    mapped: usize,
    generation: u64,
    busy: u32,
    cpu: Option<[u32; 24]>,
    bound: Option<(usize, u64, Row)>,
    replay: bool,
    reported: bool,
    veto: Vec<(usize, u64, u32)>,
    veto_overflow: bool,
}
#[derive(Default)]
struct Ledger {
    arm: u64,
    until: Option<Instant>,
    slots: Vec<Slot>,
    sequence: u64,
    bulk: u16,
}
static L: LazyLock<Mutex<Ledger>> = LazyLock::new(Default::default);
pub(crate) fn watching() -> bool {
    live()
}
fn live() -> bool {
    LIVE.load(Acquire)
}
fn timely(l: &Ledger) -> bool {
    let yes = l.until.is_some_and(|v| Instant::now() <= v);
    if !yes {
        LIVE.store(false, Release)
    }
    yes
}
pub(super) fn register(
    arm: u64,
    frame: u64,
    epoch: u64,
    list: usize,
    sh: &Shadow,
    off: usize,
    (title, mapped, kind): (usize, usize, &str),
) {
    if !enabled()
        || kind != "ordinary_card_mirror_cpu_staging"
        || off.checked_add(124).is_none()
        || epoch == 0
        || list == 0
    {
        return;
    }
    let Ok(mut l) = L.lock() else { return };
    if arm > l.arm {
        *l = Ledger {
            arm,
            until: Some(Instant::now() + Duration::from_secs(18)),
            ..Default::default()
        };
        LIVE.store(true, Release)
    }
    if arm != l.arm || !timely(&l) || l.slots.len() >= 16 {
        return;
    }
    let k = Key {
        arm,
        frame,
        epoch,
        list,
        id: sh.id(),
        native: sh.buffer.as_raw() as usize,
        off,
    };
    l.slots.push(Slot {
        k,
        title,
        mapped,
        generation: 0,
        busy: 0,
        cpu: None,
        bound: None,
        replay: false,
        reported: false,
        veto: Vec::new(),
        veto_overflow: false,
    });
}
/// Consume the original guarded read exactly once, forward all bytes, and retain ONLY the 24 observed transform lanes.
/// A partial/oversize/out-of-budget/overlapping refresh revokes its sample, never substitutes zero as evidence.
pub(crate) unsafe fn bulk(
    sh: &Shadow,
    offset: usize,
    src: *const u8,
    dst: *mut u8,
    n: usize,
) -> bool {
    if !live() {
        return false;
    }
    let Some(end) = offset.checked_add(n) else {
        return false;
    };
    let (mut hits, mut count) = ([(0usize, 0usize); 16], 0usize);
    let (mut relevant, mut sequence, mut arm) = (false, 0, 0);
    {
        let Ok(mut l) = L.lock() else { return false };
        if !timely(&l) {
            return false;
        }
        for w in &l.slots {
            if w.k.id == sh.id() && offset < w.k.off + 124 && w.k.off < end {
                relevant = true;
                break;
            }
        }
        if relevant {
            arm = l.arm;
            l.sequence += 1;
            sequence = l.sequence;
            let room = l.bulk < 128 && n <= 65536 && crate::copystat::mode() == 0;
            for (j, w) in l.slots.iter_mut().enumerate() {
                if w.k.id != sh.id() || offset >= w.k.off + 124 || w.k.off >= end {
                    continue;
                }
                w.cpu = None;
                w.generation = sequence;
                let Some(rel) = w.k.off.checked_sub(offset) else {
                    continue;
                };
                if !room
                    || rel + 124 > n
                    || w.busy != 0
                    || w.title != (src as usize).saturating_add(rel)
                    || w.mapped != (dst as usize).saturating_add(rel)
                {
                    continue;
                }
                hits[count] = (j, rel);
                count += 1;
                w.busy = 1;
            }
            if count != 0 {
                l.bulk += 1
            }
        }
    }
    if count == 0 {
        return false;
    }
    // n <= 64KiB and at most 16 slots can hold an in-flight request at once. The normal non-title fallback fills all bytes.
    let stamp = super::begin();
    let mut b = Vec::<u8>::new();
    let allocated = b.try_reserve_exact(n).is_ok();
    let ok = if allocated {
        b.resize(n, 0);
        let ok = crate::host::copy_mapped_receipt(b.as_mut_ptr(), src, n, false);
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), dst, n) };
        ok
    } else {
        false
    };
    if allocated {
        super::cpu(
            stamp,
            dst as usize,
            src as usize,
            n,
            ok,
            "shadow_bulk_private_forwarded",
            0,
        );
    };
    if let Ok(mut l) = L.lock()
        && l.arm == arm
    {
        for &(j, rel) in &hits[..count] {
            if let Some(w) = l.slots.get_mut(j) {
                // Arm rollover cannot install data from a prior watch even if its vector index is reused.
                if w.k.id != sh.id() || w.k.off != offset + rel || w.title != (src as usize) + rel {
                    continue;
                }
                if w.busy != 0 {
                    w.busy -= 1
                }
                if ok && w.generation == sequence && w.busy == 0 {
                    w.cpu = Some(std::array::from_fn(|i| {
                        let a = rel + words::lane(i);
                        u32::from_le_bytes(b[a..a + 4].try_into().unwrap())
                    }))
                }
            }
        }
    }
    allocated
}
#[derive(Clone)]
pub(crate) struct Seed {
    pub k: Key,
    pub generation: u64,
    pub cpu: Option<[u32; 24]>,
}
impl Seed {
    pub(crate) fn key(&self) -> (u64, usize, usize) {
        (self.k.id, self.k.native, self.k.off)
    }
}
static IN_USE: AtomicUsize = AtomicUsize::new(0);
pub(crate) struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, Ordering::AcqRel);
    }
}
pub(crate) struct Probe {
    pub seeds: Vec<Seed>,
    pub list: AtomicUsize,
    pub scatter: AtomicBool,
    pub lease: Arc<Permit>,
}
pub(crate) fn prepare(dirty: &[(Arc<Shadow>, crate::shadow::DirtyRanges)]) -> Option<Box<Probe>> {
    if !live() {
        return None;
    }
    let l = L.lock().ok()?;
    if !timely(&l) {
        return None;
    }
    let seeds: Vec<_> = l
        .slots
        .iter()
        .filter(|w| {
            !w.reported
                && dirty
                    .iter()
                    .any(|(s, _)| s.id() == w.k.id && s.buffer.as_raw() as usize == w.k.native)
        })
        .map(|w| Seed {
            k: w.k,
            generation: w.generation,
            cpu: if w.busy == 0 { w.cpu } else { None },
        })
        .collect();
    if seeds.is_empty()
        || IN_USE
            .fetch_update(AcqRel, Acquire, |n| (n < 8).then_some(n + 1))
            .is_err()
    {
        return None;
    }
    Some(Box::new(Probe {
        seeds,
        list: AtomicUsize::new(0),
        scatter: AtomicBool::new(false),
        lease: Arc::new(Permit),
    }))
}
#[derive(Clone)]
pub(crate) struct Row {
    pub seed: Seed,
    pub words: Result<Words, &'static str>,
    pub prelude: usize,
    pub upload: usize,
}
pub(crate) struct Batch {
    pub rows: Vec<Row>,
    pub _lease: Arc<Permit>,
}
pub(crate) fn bind(
    batch: Option<&Batch>,
    q: usize,
    fence: u64,
    lists: &[Option<ID3D12CommandList>],
) {
    let Some(batch) = batch else { return };
    if q == 0 || fence == 0 {
        return;
    }
    let Ok(mut l) = L.lock() else { return };
    for row in &batch.rows {
        let k = row.seed.k;
        let n = lists
            .iter()
            .flatten()
            .filter(|a| a.as_raw() as usize == k.list)
            .take(2)
            .count();
        if n == 0 {
            continue;
        }
        if let Some(w) = l.slots.iter_mut().find(|w| w.k == k) {
            if n != 1 || w.bound.is_some() {
                w.replay = true
            } else {
                w.bound = Some((q, fence, row.clone()))
            }
        }
    }
}
/// Exact renderer writer-helper after successful recording, ahead of submit's draw. Older
/// retained overlays are conservatively vetoed too (timing may split one submission into groups).
pub(crate) fn overlay(q: usize, goal: u64, native: usize, at: u64, n: u64) {
    if !live() {
        return;
    }
    let Ok(mut l) = L.lock() else { return };
    for w in &mut l.slots {
        if w.reported || w.k.native != native {
            continue;
        }
        let m = words::overlap(w.k.off, at, n);
        if m == 0 {
            continue;
        }
        if let Some(v) = w.veto.iter_mut().find(|v| (v.0, v.1) == (q, goal)) {
            v.2 |= m
        } else if w.veto.len() < 8 {
            w.veto.push((q, goal, m))
        } else {
            w.veto_overflow = true
        }
    }
}
pub(crate) fn complete(
    frame: u64,
    epoch: u64,
    list: usize,
    sh: &Shadow,
    off: u64,
    (q, f, done): (usize, u64, u64),
    [cur, prev]: [Option<&[u32; 12]>; 2],
) {
    if !enabled() {
        return;
    }
    let Ok(mut l) = L.lock() else { return };
    let expired = !timely(&l);
    let Some(w) = l.slots.iter_mut().find(|w| {
        w.k.frame == frame
            && w.k.epoch == epoch
            && w.k.list == list
            && w.k.id == sh.id()
            && w.k.native == sh.buffer.as_raw() as usize
            && u64::try_from(w.k.off) == Ok(off)
    }) else {
        return;
    };
    if w.reported {
        return;
    }
    w.reported = true;
    let veto = if w.veto_overflow {
        0xffffff
    } else {
        w.veto
            .iter()
            .filter(|v| v.0 != q || v.1 <= f)
            .fold(0, |a, v| a | v.2)
    };
    let mut qualified = 0;
    let (mut cp, mut sc, mut equal, mut upload, mut prelude, mut generation) = (0, 0, 0, 0, 0, 0);
    let reason = if expired {
        "expired_before_fenced_join"
    } else if w.replay {
        "ambiguous_draw_submission"
    } else if let Some((queue, fence, row)) = &w.bound {
        prelude = row.prelude;
        upload = row.upload;
        generation = row.seed.generation;
        if (*queue, *fence) != (q, f) {
            "different_draw_queue_or_fence"
        } else {
            match &row.words {
                Err(e) => *e,
                Ok(v) => {
                    cp = v.copy;
                    sc = v.scatter;
                    match &row.seed.cpu {
                        None => "no_confirmed_guarded_refresh_before_owned_take",
                        Some(cpu) => match words::confirm(v, cpu, cur, prev, f, done) {
                            None => "incomplete_or_removed_fence",
                            Some(mask) => {
                                equal = mask;
                                qualified = words::qualified(
                                    equal,
                                    veto,
                                    1,
                                    if w.replay { 2 } else { 1 },
                                    (*queue, *fence),
                                    (q, f),
                                );
                                if cp | sc == 0 {
                                    "no_dirty_word_in_this_same_submit"
                                } else if equal == 0 {
                                    "branch_or_word_mismatch"
                                } else if qualified == 0 {
                                    "known_post_upload_writer_or_veto_budget"
                                } else {
                                    "ordered_physical_words_match"
                                }
                            }
                        },
                    }
                }
            }
        }
    } else {
        "no_matching_owned_prelude_in_draw_submit"
    };
    tracing::info!(target:"victory_gpu::native_taa",frame,epoch,list,q,f,done,shadow=sh.id(),off,upload,prelude,generation,copy_word_mask=cp,scatter_word_mask=sc,equal_word_mask=equal,known_overlay_veto_mask=veto,matched_word_mask=qualified,current_branch=cur.is_some(),previous_branch=prev.is_some(),reason,logical_identity=false,"NTINST_TRANSFER fenced original upload and private branch read; not an exclusive writer or entity");
}
