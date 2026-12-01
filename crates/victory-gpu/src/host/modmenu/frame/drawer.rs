//! The presenter's side: lists of our own for the menu, run right behind the
//! present's copy list and before `Present`, the same way the copy list
//! runs (sent ahead with it, or run and waited for with it).
//!
//! With the switch off (or the menu hidden) [`Drawer::record`] is never
//! called, and a drawer holds no card object at all. On a removed device or
//! any failure it goes quiet for the rest of the run: the title's frames are
//! never touched by it, and nothing panics.

use std::sync::atomic::Ordering;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::paint::{MAX_SLOTS, Painter};
use super::{COST, CPU_NS, Change, DRAWN, Quad, REBUILDS, change, layout, quads};
use crate::host::{FINISHED, Host, HostList};

/// What the layout and quads were made for.
struct Made {
    generation: u64,
    interactive: bool,
    size: (u32, u32),
    scale: u32,
    quads: Vec<Quad>,
}

pub(crate) struct Drawer {
    painter: Option<Painter>,
    /// A list for each draw in the air, and the submission it last flew as
    /// (0: none, or waited for).
    lists: Vec<(HostList, u64)>,
    quiet: bool,
    seen: Option<(DXGI_FORMAT, (u32, u32))>,
    made: Option<Made>,
}

impl Drawer {
    pub(crate) const fn new() -> Drawer {
        Drawer { painter: None, lists: Vec::new(), quiet: false, seen: None, made: None }
    }

    /// Card objects held (none until the first draw).
    #[cfg(test)]
    pub(crate) fn resources(&self) -> usize {
        self.lists.len() + self.painter.as_ref().map_or(0, |p| 1 + p.resources())
    }

    /// Records the menu onto `back` (the swap chain's buffer of `size` and
    /// `format`, in the PRESENT state) on a list of ours, closed. Returns the
    /// list's number for [`Self::list`], or `None` when nothing is to be run.
    pub(crate) fn record(&mut self, host: &Host, back: &ID3D12Resource, format: DXGI_FORMAT, size: (u32, u32)) -> Option<usize> {
        if self.quiet || !super::shown() {
            return None;
        }
        let began = Instant::now();
        // Not the title's: the frame recorder leaves it out (as the numbers box's).
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        // SAFETY: a plain query.
        if let Err(e) = unsafe { host.device.GetDeviceRemovedReason() } {
            self.go_quiet(&format!("the device was removed ({e})"));
            return None;
        }
        let (generation, view) = super::current()?;
        let interactive = super::interactive();
        let now = (format, size);
        let how = change(self.seen, now);
        self.seen = Some(now);
        if how == Change::Format || self.painter.is_none() {
            // After a format change nothing is in the air (the buffers were
            // made again behind a settle); the old painter goes at once.
            if how == Change::Format {
                REBUILDS.fetch_add(1, Ordering::Relaxed);
            }
            self.painter = None;
            match Painter::new(&host.device, format, host.timestamp_frequency()) {
                Ok(p) => self.painter = Some(p),
                Err(e) => {
                    self.go_quiet(&format!("no pipeline: {e}"));
                    return None;
                }
            }
        }
        let stale = self.made.as_ref().is_none_or(|m| m.generation != generation || m.interactive != interactive || m.size != size);
        if stale {
            let l = layout(&view, interactive, size);
            let q = quads(&l);
            self.made = Some(Made { generation, interactive, size, scale: l.scale, quads: q });
        }
        let made = self.made.as_ref()?;
        let finished = FINISHED.load(Ordering::Acquire);
        let slot = match self.lists.iter().position(|(_, flown)| *flown <= finished) {
            Some(i) => i,
            None if self.lists.len() < MAX_SLOTS => {
                let list = match host.new_list() {
                    Ok(l) => l,
                    Err(e) => {
                        self.go_quiet(&format!("no list: {e}"));
                        return None;
                    }
                };
                list.close();
                self.lists.push((list, 0));
                self.lists.len() - 1
            }
            // Every list is still in the air: the menu skips this frame.
            None => return None,
        };
        let list = &self.lists[slot].0;
        list.reset();
        list.keep(back);
        let painter = self.painter.as_mut()?;
        let recorded = painter.record(&list.list, slot, back, size, made.scale, &made.quads, generation);
        list.close();
        self.lists[slot].1 = 0;
        if let Err(e) = recorded {
            self.go_quiet(&e);
            return None;
        }
        COST[CPU_NS].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        COST[DRAWN].fetch_add(1, Ordering::Relaxed);
        Some(slot)
    }

    /// The closed list of a [`Self::record`].
    pub(crate) fn list(&self, slot: usize) -> &HostList {
        &self.lists[slot].0
    }

    /// The list flew as submission `flown` (not waited for).
    pub(crate) fn flew(&mut self, slot: usize, flown: u64) {
        self.lists[slot].1 = flown;
    }

    /// Cost of running it, for the frame line.
    pub(crate) fn add_cpu(&self, began: Instant) {
        COST[CPU_NS].fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    fn go_quiet(&mut self, why: &str) {
        self.quiet = true;
        // (Not dropped here: a list of ours may be in the air; the objects go with the presenter.)
        tracing::warn!(why, "mod menu in the frame: stopped for this run; the title's frames are untouched");
    }
}
