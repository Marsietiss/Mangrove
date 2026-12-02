//! `VICTORY_HOME_REBAR` (off by default, live at launch): a title buffer whose
//! memory the CPU writes and the card only reads gets its host copy in card
//! memory the CPU maps (`D3D12_HEAP_TYPE_GPU_UPLOAD`, the Resizable BAR), the
//! way [`crate::shadow`]'s `VICTORY_WC_BAR=3` places a write-combined buffer
//! shaders cannot write. A placed copy has no card side, so no page of it is
//! sent up and nothing is compared: the refresh writes the title's changed
//! pages straight into the mapping, one bus copy a place of two (a copy into
//! the CPU's side, then a copy of that into the card's).
//!
//! What may be placed (`crate::home::classify`), in this order:
//! - a buffer shaders cannot write: its resource has no
//!   `D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS`, so no shader byte can ever
//!   land in the copy (LD-A1, the console's own split);
//! - every 4 KiB piece of it is `WC` or `GPU_RO` by the title's
//!   `XMemVirtualAlloc` protection (`crate::memclass`): memory the CPU writes
//!   and the GPU reads, never memory whose GPU writes the CPU is meant to
//!   see;
//! - the read census (`VICTORY_UNIFIED_READ_BLOCKS`, `crate::memclass`'s
//!   [`Census`], and with `VICTORY_READ_CENSUS` on the live census of our own
//!   readers, `crate::readcensus`) covered the whole portion and found no read
//!   of it. A portion the census names a read in, or one it does not cover,
//!   stays in the PC's memory: a CPU read of card memory runs at about
//!   40 MB/s;
//! - the ring book (`crate::ringbook`, the placement profile) is on, and no
//!   chunk it booked overlaps the portion. Our list translation reads the
//!   upload ring (its descriptor tables), and the ring is the one title
//!   region with a reader of ours; with the profile off nothing is placed.
//!
//! The off path changes nothing: [`on`] reads the variable once and
//! [`wanted`] returns before any lock is taken or any counter is touched.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::memclass::{self, Census};

victory_core::launch_var!("VICTORY_HOME_REBAR", "", "A CPU-writes, GPU-reads title buffer's host copy in CPU-mapped card memory (Resizable BAR) when the read census finds no CPU reader; unset/0 off");

/// Why a portion was, or was not, placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Placed: in CPU-mapped card memory.
    Place,
    /// The resource lets shaders write it (unordered access).
    Uav,
    /// A piece of it is not `WC` or `GPU_RO` memory.
    Class,
    /// The ring book, the placement profile, is off.
    NoProfile,
    /// The read census names a CPU read in the portion.
    CensusRead,
    /// The read census did not cover the portion.
    CensusBlind,
    /// A chunk the ring book booked (our list translation reads the ring).
    OurReader,
    /// Placed as asked, but no room under the card copies' caps.
    Budget,
}

/// Whether the switch is on (read once: not a live switch).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HOME_REBAR").is_some_and(|v| v == "1"))
}

/// The rule: whether a portion with these pieces, this census and this
/// profile is placed (the pure form, for the test and [`wanted`]).
pub(crate) fn classify(
    allow_uav: bool,
    pieces: &[(u64, u64, usize)],
    census: Census,
    profile: bool,
    our_reader: bool,
) -> Verdict {
    if allow_uav {
        return Verdict::Uav;
    }
    if pieces.is_empty()
        || !pieces.iter().all(|&(_, _, class)| class == memclass::WC || class == memclass::GPU_RO)
    {
        return Verdict::Class;
    }
    if !profile {
        return Verdict::NoProfile;
    }
    match census {
        Census::Read => return Verdict::CensusRead,
        Census::Blind => return Verdict::CensusBlind,
        Census::Clear => {}
    }
    if our_reader {
        return Verdict::OurReader;
    }
    Verdict::Place
}

/// Whether the host copy of title memory `[start, start + len)` is placed in
/// CPU-mapped card memory; `Some(pieces)`, the portions it holds. Off, or
/// not placed: `None`, and nothing changes.
pub(crate) fn wanted(start: u64, len: u64, allow_uav: bool) -> Option<usize> {
    if !on() {
        return None;
    }
    let pieces = memclass::pieces(start, len);
    let profile = crate::ringbook::on();
    let verdict = if allow_uav || pieces.is_empty() {
        classify(allow_uav, &pieces, Census::Blind, profile, false)
    } else if !pieces.iter().all(|&(_, _, c)| c == memclass::WC || c == memclass::GPU_RO) {
        Verdict::Class
    } else if !profile {
        Verdict::NoProfile
    } else {
        let end = start.saturating_add(len);
        let census = memclass::read_census(start, end);
        let our_reader = crate::ringbook::booked_overlaps(start as usize, end as usize);
        classify(false, &pieces, census, profile, our_reader)
    };
    if verdict == Verdict::Place {
        return Some(pieces.len());
    }
    fallback(verdict);
    None
}

/// Portions placed (`n`, its pieces), and the title bytes they hold.
static PLACED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Title bytes refreshed into placed copies since the last frame line: the
/// send copy those bytes no longer take.
static REFRESHED: AtomicU64 = AtomicU64::new(0);
/// Fallbacks by [`Verdict`], in its order but for `Place`/`Budget`.
static FALLBACK: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

fn index(verdict: Verdict) -> usize {
    match verdict {
        Verdict::Place | Verdict::Budget => 6,
        Verdict::Uav => 0,
        Verdict::Class => 1,
        Verdict::NoProfile => 2,
        Verdict::CensusRead => 3,
        Verdict::CensusBlind => 4,
        Verdict::OurReader => 5,
    }
}

/// A copy was placed: `pieces` portions and `bytes` title bytes.
pub(crate) fn placed(pieces: usize, bytes: u64) {
    PLACED[0].fetch_add(pieces as u64, Relaxed);
    PLACED[1].fetch_add(bytes, Relaxed);
}

/// `bytes` of title memory were written into a placed copy (a bus copy the
/// card reads; the copy that used to go up on the prepare thread is gone).
pub(crate) fn refreshed(bytes: u64) {
    REFRESHED.fetch_add(bytes, Relaxed);
}

/// A portion was not placed, for `why`.
pub(crate) fn fallback(why: Verdict) {
    FALLBACK[index(why)].fetch_add(1, Relaxed);
}

/// The frame line (the switch on, or something counted).
pub(crate) fn line(frames: f64) -> Option<String> {
    let placed = PLACED[0].swap(0, Relaxed);
    let bytes = PLACED[1].swap(0, Relaxed);
    let refreshed = REFRESHED.swap(0, Relaxed) as f64 / frames.max(1.0) / 1e6;
    let f = FALLBACK.each_ref().map(|n| n.swap(0, Relaxed));
    if !on() && placed + bytes == 0 && f.iter().all(|&n| n == 0) && refreshed == 0.0 {
        return None;
    }
    Some(format!(
        "homes per frame (VICTORY_HOME_REBAR={}): portions placed in CPU-mapped card memory {}, {} MB (their host copy has no card \
         side: the upload copy is gone), {refreshed:.2} MB of title memory written into them; fallbacks: shader-writable {}, other \
         memory class {}, no ring-book profile {}, census read {}, census blind {}, our reader (a booked ring chunk) {}, no room {}",
        if on() { "1" } else { "0" },
        placed,
        bytes as f64 / 1e6,
        f[0],
        f[1],
        f[2],
        f[3],
        f[4],
        f[5],
        f[6],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wc_pieces() -> Vec<(u64, u64, usize)> {
        vec![(0, 4096, memclass::WC)]
    }

    fn gpu_ro_pieces() -> Vec<(u64, u64, usize)> {
        vec![(0, 4096, memclass::GPU_RO)]
    }

    /// MUST FAIL on a build that places without the census: a portion the
    /// census names a read in is never placed (a CPU read of card memory is
    /// about 40 MB/s), and neither is one the census did not cover.
    #[test]
    fn home_places_only_what_the_census_found_clear() {
        assert_eq!(classify(false, &wc_pieces(), Census::Clear, true, false), Verdict::Place);
        assert_eq!(classify(false, &gpu_ro_pieces(), Census::Clear, true, false), Verdict::Place);
        let mixed = vec![(0, 4096, memclass::WC), (4096, 8192, memclass::GPU_RO)];
        assert_eq!(classify(false, &mixed, Census::Clear, true, false), Verdict::Place, "a buffer of both classes qualifies");
        assert_eq!(
            classify(false, &wc_pieces(), Census::Read, true, false),
            Verdict::CensusRead,
            "a portion with a census CPU read must stay in the PC's memory (MUST FAIL if the census gate is dropped)"
        );
        assert_eq!(
            classify(false, &gpu_ro_pieces(), Census::Blind, true, false),
            Verdict::CensusBlind,
            "a portion the census did not cover must stay in the PC's memory (MUST FAIL if the coverage gate is dropped)"
        );
    }

    /// MUST FAIL on a build that reads the learned file alone: with the live
    /// read census on (`VICTORY_READ_CENSUS`, diag), a portion one of our
    /// readers touched is refused (there is no card-memory read at PC speed
    /// to hide it), and a watched portion no reader touched is eligible.
    #[test]
    fn home_refuses_a_portion_the_live_census_read() {
        crate::readcensus::test_on(true);
        crate::readcensus::forget();
        crate::memclass::forget_read_census();
        let base = 0x7f50_0000_0000u64;
        crate::readcensus::cover(base, base + 0x2000);
        let pieces = vec![(base, base + 0x2000, memclass::WC)];
        let clear = memclass::read_census(base, base + 0x2000);
        assert_eq!(clear, Census::Clear);
        assert_eq!(
            classify(false, &pieces, clear, true, false),
            Verdict::Place,
            "a watched portion no reader touched is eligible"
        );
        crate::readcensus::record((base + 0x1000) as usize, 0x200);
        let read = memclass::read_census(base, base + 0x2000);
        assert_eq!(read, Census::Read);
        assert_eq!(
            classify(false, &pieces, read, true, false),
            Verdict::CensusRead,
            "MUST FAIL if the live census is not consulted: a portion our reader touched must stay in the PC's memory"
        );
        crate::readcensus::test_on(false);
        crate::readcensus::forget();
        crate::memclass::forget_read_census();
    }

    /// MUST FAIL on a build that places memory shaders can write, or memory
    /// that is not CPU-writes/GPU-reads, or that places with no profile: the
    /// gates refuse each, and every class but `WC` and `GPU_RO` is refused.
    #[test]
    fn home_refuses_shader_writes_other_classes_and_no_profile() {
        assert_eq!(classify(true, &wc_pieces(), Census::Clear, true, false), Verdict::Uav, "MUST FAIL if the UAV gate is dropped");
        for class in [memclass::COHERENT, memclass::NONCOHERENT, memclass::CPU_ONLY, memclass::UNCACHED, memclass::UNKNOWN] {
            assert_eq!(
                classify(false, &[(0, 4096, class)], Census::Clear, true, false),
                Verdict::Class,
                "class {} must not be placed",
                memclass::NAMES[class]
            );
        }
        assert_eq!(classify(false, &[], Census::Clear, true, false), Verdict::Class, "no piece, no placement");
        assert_eq!(
            classify(false, &wc_pieces(), Census::Clear, false, false),
            Verdict::NoProfile,
            "without the ring book there is no profile to tell the ring apart (MUST FAIL if the profile gate is dropped)"
        );
        assert_eq!(
            classify(false, &wc_pieces(), Census::Clear, true, true),
            Verdict::OurReader,
            "a booked ring chunk must stay in the PC's memory (MUST FAIL if the ring gate is dropped)"
        );
        // The census is asked only after the cheap gates: a shader-written
        // buffer is refused whatever the census says.
        assert_eq!(classify(true, &wc_pieces(), Census::Read, true, false), Verdict::Uav);
    }

    /// Off: nothing is asked, nothing is counted, and the old path stands.
    #[test]
    fn home_off_changes_nothing() {
        assert!(!on(), "VICTORY_HOME_REBAR is unset in the test run");
        let before = [PLACED[0].load(Relaxed), PLACED[1].load(Relaxed), REFRESHED.load(Relaxed)];
        assert!(wanted(0x7f00_0000_0000, 4096, false).is_none());
        assert_eq!([PLACED[0].load(Relaxed), PLACED[1].load(Relaxed), REFRESHED.load(Relaxed)], before);
        assert!(FALLBACK.each_ref().iter().all(|n| n.load(Relaxed) == 0));
    }

    /// The census parser: a clean site covers its reservation; a read site
    /// refuses it, with or without block detail; a site with no line is
    /// blind; a clean site with blocks listed is read (fail closed).
    #[test]
    fn the_read_census_tells_clean_read_and_blind() {
        let text = "\
# attr_skip learned allocations
clean 1 0x83 0x200000 0
read 1 0x83 0x10000 0
clean 1 0x83 0x10000 1
blocks read 1 0x83 0x10000 1 3
";
        let file = memclass::parse_read_blocks(text);
        assert_eq!(file.len(), 3, "three sites");
        let site = &file[&(0x83, 0x20_0000, 0)];
        assert_eq!(site.status, memclass::SiteRead::Clean);
        assert!(site.spans.is_empty());
        assert_eq!(file[&(0x83, 0x10000, 0)].status, memclass::SiteRead::Read);
        let contradiction = &file[&(0x83, 0x10000, 1)];
        assert_eq!(contradiction.status, memclass::SiteRead::Read, "a clean site listing read blocks is read (fail closed)");
        assert_eq!(contradiction.spans, vec![(3, 4)]);
    }
}