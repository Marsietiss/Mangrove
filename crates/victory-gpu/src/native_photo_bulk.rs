//! CPU observation only. A ticket can be created only from the actual primary df11
//! descriptor. It lives on the existing two-frame GPU witness packet.
use super::Shadow;
use crate::descriptor::host::photo_book::Source;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use windows::core::Interface;
#[path = "native_photo_bulk_logic.rs"]
mod protocol;
use protocol::Ledger;

#[derive(Default)]
pub(crate) struct Window(OnceLock<Mutex<Weak<Ticket>>>);
pub(crate) struct Ticket(Mutex<Ledger>);

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_NATIVE_TAA_PHOTO_BULK").as_deref() == Ok("1"))
}
victory_core::launch_var!("VICTORY_NATIVE_TAA_PHOTO_BULK", "0", "The guarded 64 KiB bulk photo source observed (1; off: none)");

pub(crate) fn arm(source: &Source) -> Result<Arc<Ticket>, &'static str> {
    if !enabled()
        || !source.current()
        || source.offset != 0
        || source.bytes != 16
        || crate::copystat::mode() != 0
    {
        return Err("not_exact_guarded_bulk_source");
    }
    let s = source.bulk_shadow.upgrade().ok_or("shadow_expired")?;
    if s.in_place()
        || s.window
        || s.mapped
        || s.width() != 65536
        || s.span().1 < 8
        || s.buffer.as_raw() != source.resource.as_raw()
    {
        return Err("not_normal_retained_shadow");
    }
    let mut slot = s
        .photo_bulk
        .0
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "window_lock")?;
    if let Some(older) = slot.upgrade() {
        if let Ok(mut old) = older.0.lock() {
            old.overlap()
        }
        return Err("overlapping_packet_for_shadow");
    }
    let t = Arc::new(Ticket(Mutex::new(Ledger::default())));
    *slot = Arc::downgrade(&t);
    Ok(t)
}

impl Ticket {
    pub(crate) fn cut(&self, queue: usize, fence: u64, count: usize) {
        if let Ok(mut l) = self.0.lock() {
            l.cut(queue, fence, count)
        }
    }
    #[expect(clippy::too_many_arguments, reason="attributes readback bits to the exact frame, copy generation, slot and queue fence")]
    pub(crate) fn report(
        &self,
        frame: u64,
        seq: u64,
        generation: u64,
        slot: u32,
        queue: usize,
        fence: u64,
        gpu: [u32; 2],
    ) {
        let Ok(l) = self.0.lock() else { return };
        let result = l.outcome(queue, fence, gpu);
        tracing::info!(target:"victory_gpu::native_taa",frame,seq,generation,slot,queue,fence,
            covered_calls=l.transfers,upload_bits=?l.words,gpu_bits=?gpu,result,
            "NTPHOTO_BULK same-resource copy payload comparison only; semantics=unassigned");
    }
}

/// Try only on the actual ordinary host refresh. The caller owns a writable,
/// non-in-place host mapping of `n` bytes, not a title destination. No new title
/// read, no read of a live D3D mapping, no GPU work. Returns true only when it
/// performed the complete original transfer (including its normal fallback).
pub(super) unsafe fn copy(s: &Shadow, off: usize, src: *const u8, dst: *mut u8, n: usize) -> bool {
    if off >= 8 || n == 0 {
        return false;
    }
    let Some(w) = s.photo_bulk.0.get().and_then(|m| m.lock().ok()?.upgrade()) else {
        return false;
    };
    let Ok(mut entry) = w.0.lock() else {
        return false;
    };
    if !entry.start(off, n) {
        return false;
    }
    drop(entry); // No production memory or copy code under the observer lock.
    let seen = protocol::via_private(
        n,
        |private| crate::host::copy_mapped_receipt(private.as_mut_ptr(), src, private.len(), false),
        |private| {
            // SAFETY: same destination and extent as the normal refresh; the private
            // allocation is disjoint; copy_mapped_receipt filled the non-title range.
            unsafe { std::ptr::copy_nonoverlapping(private.as_ptr(), dst, private.len()) }
        },
    );
    if let Ok(mut l) = w.0.lock() {
        l.finish(seen.as_ref().ok().copied().flatten())
    }
    seen.is_ok() // Reserve failure: no source read or write yet; take ordinary path.
}
