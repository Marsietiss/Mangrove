//! Pure CPU protocol used by the renderer's guarded bulk-copy observer.
#[derive(Default)]
pub(super) struct Ledger {
    pub(super) transfers: u32,
    pub(super) words: Option<[u32; 2]>,
    busy: bool,
    bad: bool,
    submit: Option<(usize, u64)>,
}
impl Ledger {
    pub(super) fn start(&mut self, offset: usize, bytes: usize) -> bool {
        if offset >= 8 || bytes == 0 {
            return false;
        }
        self.transfers = self.transfers.saturating_add(1);
        if self.transfers != 1
            || self.bad
            || self.busy
            || self.submit.is_some()
            || offset != 0
            || !(8..=65536).contains(&bytes)
        {
            self.bad = true;
            return false;
        }
        self.busy = true;
        true
    }
    pub(super) fn finish(&mut self, words: Option<[u32; 2]>) {
        if !self.busy || self.submit.is_some() {
            self.bad = true
        }
        self.busy = false;
        self.words = words;
    }
    pub(super) fn cut(&mut self, queue: usize, fence: u64, count: usize) {
        if queue == 0 || fence == 0 || self.busy || self.submit.is_some() || count != 1 {
            self.bad = true
        }
        self.submit = Some((queue, fence));
    }
    pub(super) fn overlap(&mut self) {
        self.bad = true;
    }
    pub(super) fn outcome(&self, queue: usize, fence: u64, gpu: [u32; 2]) -> &'static str {
        if self.bad || self.busy {
            return "ambiguous_overlap_partial_or_replay";
        }
        match self.submit {
            None => "missing_submit_cut",
            Some(s) if s != (queue, fence) => "different_submit",
            _ if self.transfers == 0 => "no_bulk_copy_in_window",
            _ => match self.words {
                None => "unconfirmed_transfer",
                Some(w) if w == gpu => "same_bits",
                Some(_) => "different_bits",
            },
        }
    }
}
/// The guarded copy populates all n bytes for a host (non-title) destination,
/// including its existing zero/fallback policy. An unconfirmed copy is forwarded
/// normally but is NEVER a measurement. Retain only offsets 0 and 4.
pub(super) fn via_private(
    n: usize,
    read: impl FnOnce(&mut [u8]) -> bool,
    write: impl FnOnce(&[u8]),
) -> Result<Option<[u32; 2]>, ()> {
    if !(8..=65536).contains(&n) {
        return Err(());
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(n).map_err(|_| ())?;
    buf.resize(n, 0);
    let whole = read(&mut buf);
    write(&buf);
    Ok(whole.then(|| {
        [
            u32::from_le_bytes(buf[..4].try_into().unwrap()),
            u32::from_le_bytes(buf[4..8].try_into().unwrap()),
        ]
    }))
}
#[cfg(test)]
#[path = "native_photo_bulk_tests.rs"]
mod tests;
