//! (a) of `inplace_land`: parts of the title's sections opened as heaps on
//! our own view of each whole section, keyed by section and 2 MiB offset,
//! the one 64 KiB page when the 2 MiB part is refused (after lxcky77's Task B
//! part cache: the key, the cut at the section's end, the refusals kept, the
//! budget under memory pressure). Opened and counted; nothing is written
//! through them. When the runtime lets go of a section its parts are handed
//! back to be retired ahead of our view of it
//! (`crate::inplace::title_memory_section_gone`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{LazyLock, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use super::{PARTS_OPEN, PIECE, add, room, st};

/// A part of a section opened as a heap, when the host takes it.
pub(crate) const PART: u64 = 2 << 20;
/// Parts opened per plan at most: each opening asks the driver.
const OPENS_PER_PLAN: usize = 4;

/// Where a title page is in a section, and our view of the whole section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PageAt {
    pub(crate) section: usize,
    /// The page's offset in the section.
    pub(crate) offset: u64,
    /// Our view of the whole section.
    pub(crate) base: usize,
    pub(crate) section_bytes: u64,
}

/// A part of a section opened as a heap on our view of it, with a buffer
/// placed over it. Nothing writes through it here: the count only says what
/// opens and what it locks.
pub(crate) struct Part {
    buffer: Option<ID3D12Resource>,
    _heap: ID3D12Heap,
    bytes: u64,
    big: bool,
}

// (S2: read by the slot table, `super::slots`, which only its tests use yet.)
#[cfg_attr(not(test), allow(dead_code))]
impl Part {
    /// The buffer placed over it, which its slot shows; `None` if placing
    /// it was refused.
    pub(crate) fn buffer(&self) -> Option<&ID3D12Resource> {
        self.buffer.as_ref()
    }

    /// Its bytes: 2 MiB (less at a section's end) or one 64 KiB page.
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        PARTS_OPEN[usize::from(!self.big)].fetch_sub(1, Relaxed);
        PARTS_OPEN[2].fetch_sub(self.bytes, Relaxed);
    }
}

/// What asking for a page's part found.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Got {
    /// Open already.
    Open,
    /// Opened now.
    Opened,
    /// The host refused it (and the 2 MiB part around it).
    Refused,
    /// Over `VICTORY_INPLACE_LAND_MB`.
    Budget,
    /// No opening left for this plan.
    Waiting,
}

/// What the host refused, in [`Parts::refusals`]: a 2 MiB part, a 64 KiB
/// page, the buffer placed over a part that opened.
pub(crate) const REFUSED_BIG: u8 = 0;
pub(crate) const REFUSED_PAGE: u8 = 1;
pub(crate) const REFUSED_PLACE: u8 = 2;

/// The parts open, by section, offset in it and whether 2 MiB; and those the
/// host refused (not asked again while the section lives).
#[derive(Default)]
pub(crate) struct Parts {
    open: HashMap<(usize, u64, bool), Part>,
    refused: HashSet<(usize, u64, bool)>,
    /// Refusals by what was refused (`REFUSED_*`) and the host's HRESULT:
    /// how many.
    #[cfg_attr(not(test), allow(dead_code))]
    codes: HashMap<(u8, i32), u64>,
}

/// A part opened, and the HRESULT if the buffer over it was refused.
fn open_part(device: &ID3D12Device, at: usize, bytes: u64, big: bool) -> windows::core::Result<(Part, Option<windows::core::HRESULT>)> {
    let heap = crate::inplace::open(device, crate::inplace::From::Part(at, bytes as usize))?;
    let (buffer, refused) = match crate::inplace::place(device, &heap, 0, bytes) {
        Ok(buffer) => (Some(buffer), None),
        Err(e) => (None, Some(e.code())),
    };
    PARTS_OPEN[usize::from(!big)].fetch_add(1, Relaxed);
    PARTS_OPEN[2].fetch_add(bytes, Relaxed);
    Ok((Part { buffer, _heap: heap, bytes, big }, refused))
}

impl Parts {
    fn note(&mut self, what: u8, code: windows::core::HRESULT) {
        *self.codes.entry((what, code.0)).or_default() += 1;
    }

    /// The refusals so far: what (`REFUSED_*`), HRESULT, how many; in order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn refusals(&self) -> Vec<(u8, i32, u64)> {
        let mut out: Vec<(u8, i32, u64)> = self.codes.iter().map(|(&(what, code), &n)| (what, code, n)).collect();
        out.sort_unstable();
        out
    }

    /// The parts open: (section, offset in it, whether 2 MiB), the part.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn open_parts(&self) -> impl Iterator<Item = ((usize, u64, bool), &Part)> {
        self.open.iter().map(|(&key, part)| (key, part))
    }

    /// The part that holds `page`: open, or opened now (2 MiB, else the page
    /// alone) while `opens` lasts and `room` allows, or why not.
    pub(crate) fn get(&mut self, device: &ID3D12Device, page: PageAt, opens: &mut usize, room: &dyn Fn(u64) -> bool) -> Got {
        let big_at = page.offset & !(PART - 1);
        if self.open.contains_key(&(page.section, big_at, true)) || self.open.contains_key(&(page.section, page.offset, false)) {
            return Got::Open;
        }
        let mut budget = false;
        if !self.refused.contains(&(page.section, big_at, true)) {
            // Cut at the section's end (after lxcky77's tail clamp).
            let bytes = PART.min(page.section_bytes.saturating_sub(big_at));
            if *opens == 0 {
                return Got::Waiting;
            }
            if bytes < PIECE {
                self.refused.insert((page.section, big_at, true));
            } else if room(bytes) {
                *opens -= 1;
                match open_part(device, page.base + big_at as usize, bytes, true) {
                    Ok((part, placed)) => {
                        if let Some(code) = placed {
                            self.note(REFUSED_PLACE, code);
                        }
                        self.open.insert((page.section, big_at, true), part);
                        return Got::Opened;
                    }
                    Err(e) => {
                        add(st::PARTS_REFUSED_BIG, 1);
                        self.note(REFUSED_BIG, e.code());
                        self.refused.insert((page.section, big_at, true));
                    }
                }
            } else {
                budget = true;
            }
        }
        if self.refused.contains(&(page.section, page.offset, false)) {
            return Got::Refused;
        }
        if !room(PIECE) {
            return Got::Budget;
        }
        if *opens == 0 {
            return if budget { Got::Budget } else { Got::Waiting };
        }
        *opens -= 1;
        match open_part(device, page.base + page.offset as usize, PIECE, false) {
            Ok((part, placed)) => {
                if let Some(code) = placed {
                    self.note(REFUSED_PLACE, code);
                }
                self.open.insert((page.section, page.offset, false), part);
                Got::Opened
            }
            Err(e) => {
                add(st::PARTS_REFUSED_PAGE, 1);
                self.note(REFUSED_PAGE, e.code());
                self.refused.insert((page.section, page.offset, false));
                Got::Refused
            }
        }
    }

    /// The section goes: its parts, to be dropped before our view of it is
    /// unmapped (else the unmapping fails with error 87).
    pub(crate) fn section_gone(&mut self, section: usize) -> Vec<Part> {
        self.refused.retain(|k| k.0 != section);
        let keys: Vec<(usize, u64, bool)> = self.open.keys().filter(|k| k.0 == section).copied().collect();
        keys.into_iter().filter_map(|k| self.open.remove(&k)).collect()
    }
}

static PARTS: LazyLock<Mutex<Parts>> = LazyLock::new(|| Mutex::new(Parts::default()));

/// The runtime lets go of `section` (`crate::inplace::title_memory_section_gone`):
/// the parts open on our view of it, for the caller to retire ahead of the
/// view. Empty (and no lock taken) when none was ever open.
pub(crate) fn section_gone(section: usize) -> Vec<Part> {
    if PARTS_OPEN[0].load(Relaxed) + PARTS_OPEN[1].load(Relaxed) == 0 {
        return Vec::new();
    }
    PARTS.lock().unwrap_or_else(|e| e.into_inner()).section_gone(section)
}

/// The parts that hold `pages` (title page, its section and offset): looked
/// up, opened while this plan's openings last; the pages counted by what
/// they found.
pub(super) fn census(device: &ID3D12Device, pages: impl Iterator<Item = (usize, (usize, u64))>) {
    let mut seen: Vec<(usize, (usize, u64))> = pages.collect();
    seen.sort_unstable_by_key(|p| p.1);
    seen.dedup_by_key(|p| p.1);
    if seen.is_empty() {
        return;
    }
    // Our views of the sections, made if need be (outside the parts' lock).
    let mut wholes: HashMap<usize, Option<(usize, u64)>> = HashMap::new();
    for &(page, (section, _)) in &seen {
        wholes.entry(section).or_insert_with(|| crate::inplace::whole_of(section, page));
    }
    let mut opens = OPENS_PER_PLAN;
    let mut parts = PARTS.lock().unwrap_or_else(|e| e.into_inner());
    for (_, (section, offset)) in seen {
        let Some(Some((base, section_bytes))) = wholes.get(&section).copied() else {
            add(st::PARTS_REFUSED_PAGE, 1);
            continue;
        };
        let at = PageAt { section, offset, base, section_bytes };
        // Opening only on the view the record names now: a section gone
        // meanwhile took its parts and its view with it.
        let got = if parts.open.contains_key(&(section, offset & !(PART - 1), true)) || parts.open.contains_key(&(section, offset, false)) {
            Got::Open
        } else if crate::inplace::whole_is(section, base) {
            parts.get(device, at, &mut opens, &room)
        } else {
            Got::Waiting
        };
        match got {
            Got::Open | Got::Opened => add(st::PIECES_IN_PART, 1),
            Got::Waiting => add(st::PARTS_WAITING, 1),
            Got::Budget => add(st::PARTS_BUDGET, 1),
            Got::Refused => {}
        }
    }
}

#[cfg(test)]
mod tests;
