//! LARP-CACHE-KEY-1 over a whole pipeline book: the per-program cache key's admission
//! (`super::per_program_admissions`, `xcost::may_change`) against the translator, and what
//! the key saves when `LARP_MESH_LOOP` is turned on.
//!
//! - `LARP_CACHE_KEY_BOOK`: a pipeline book, `created-shaders.bin` as `larp-gpu` writes it
//!   (`VICPSHD1`, then each console container behind its little-endian u32 length). Read
//!   only.
//! - `LARP_CACHE_KEY_JOBS`: translating threads (default 12, the game's pipeline workers).
//! - `LARP_CACHE_KEY_LIMIT`: at most this many containers (default all).
//!
//! Each container is translated with `LARP_MESH_LOOP` off and on (`xcost::MeshOverride`, on
//! the translating thread). (a) every program the admission leaves out of the key must
//! translate to the same `HostShader` both ways (`violations`, must be 0); (b) a planted
//! admission that leaves every program out would be violated by each admitted program the
//! switch changes (`planted caught`, must be > 0: the comparison sees a difference where
//! there is one, and the override reaches the translation). The off translations of the
//! whole book are what the key as before translates again on a new switch combination; the
//! on translations of the admitted programs alone are what the per-program key does.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::xcost::{MESH_LOOP, MESH_OFF, MeshOverride};

/// The containers of a book's bytes, in order; a torn last record ends it.
fn book(bytes: &[u8]) -> Vec<&[u8]> {
    const TAG: &[u8; 8] = b"VICPSHD1";
    assert!(bytes.starts_with(TAG), "not a pipeline book (created-shaders.bin)");
    let mut out = Vec::new();
    let mut at = TAG.len();
    while at + 4 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let Some(c) = bytes.get(at + 4..at + 4 + len) else { break };
        out.push(c);
        at += 4 + len;
    }
    out
}

#[derive(Default)]
struct Tally {
    programs: usize,
    admitted: usize,
    undecided: usize,
    left_out: usize,
    /// Left out and the same both ways.
    left_out_same: usize,
    /// Left out and different: a stale entry the key would serve. Must be 0.
    violations: Vec<usize>,
    /// Admitted and different: what a planted "never changes" admission would get wrong.
    planted_caught: usize,
    /// Admitted and the same (the pass left it).
    admitted_same: usize,
    untranslated_off: usize,
    off_time: Duration,
    on_admitted_time: Duration,
    /// The admission's own time (paid on every lookup, hit or miss, with the key on).
    admission_time: Duration,
}

#[test]
#[ignore = "a title's pipeline book named by LARP_CACHE_KEY_BOOK: run by hand"]
fn cache_key_admission_over_the_book() {
    let path = std::env::var("LARP_CACHE_KEY_BOOK").expect("LARP_CACHE_KEY_BOOK names created-shaders.bin");
    let bytes = std::fs::read(&path).expect("read the book");
    let mut containers = book(&bytes);
    // One program a container: the book holds each once already, keep the first.
    let mut seen = std::collections::HashSet::new();
    containers.retain(|c| seen.insert(blake3::hash(c)));
    if let Some(limit) = std::env::var("LARP_CACHE_KEY_LIMIT").ok().and_then(|v| v.parse().ok()) {
        containers.truncate(limit);
    }
    let jobs: usize = std::env::var("LARP_CACHE_KEY_JOBS").ok().and_then(|v| v.parse().ok()).unwrap_or(12).max(1);
    let (looped_before, left_before) = super::xcost::mesh_counts();
    let next = AtomicUsize::new(0);
    let tally = Mutex::new(Tally::default());
    let began = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                let mut mine = Tally::default();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&c) = containers.get(i) else { break };
                    mine.programs += 1;
                    let t = Instant::now();
                    let admission = super::per_program_admissions(c);
                    mine.admission_time += t.elapsed();
                    let admitted = admission.is_none_or(|a| a[0]);
                    let t = Instant::now();
                    let off = {
                        let _o = MeshOverride::set(MESH_OFF);
                        super::translate(c).map_err(|e| e.to_string())
                    };
                    mine.off_time += t.elapsed();
                    let t = Instant::now();
                    let on = {
                        let _o = MeshOverride::set(MESH_LOOP);
                        super::translate(c).map_err(|e| e.to_string())
                    };
                    if admitted {
                        mine.on_admitted_time += t.elapsed();
                    }
                    mine.untranslated_off += usize::from(off.is_err());
                    let same = off == on;
                    match (admission, admitted) {
                        (None, _) => mine.undecided += 1,
                        (_, true) => mine.admitted += 1,
                        (_, false) => mine.left_out += 1,
                    }
                    match (admitted, same) {
                        (false, true) => mine.left_out_same += 1,
                        (false, false) => mine.violations.push(i),
                        (true, false) => mine.planted_caught += 1,
                        (true, true) => mine.admitted_same += 1,
                    }
                }
                let mut all = tally.lock().unwrap();
                all.programs += mine.programs;
                all.admitted += mine.admitted;
                all.undecided += mine.undecided;
                all.left_out += mine.left_out;
                all.left_out_same += mine.left_out_same;
                all.violations.extend(mine.violations);
                all.planted_caught += mine.planted_caught;
                all.admitted_same += mine.admitted_same;
                all.untranslated_off += mine.untranslated_off;
                all.off_time += mine.off_time;
                all.on_admitted_time += mine.on_admitted_time;
                all.admission_time += mine.admission_time;
            });
        }
    });
    let wall = began.elapsed();
    let t = tally.into_inner().unwrap();
    let (looped_after, left_after) = super::xcost::mesh_counts();
    let unaccounted = t.programs as i64 - (t.admitted + t.undecided + t.left_out) as i64;
    eprintln!(
        "cache key book: {} programs ({} jobs, {:.1} s wall for both passes); LARP_MESH_LOOP admitted {} + undecided {} (in the key: \
         per-program key misses on turning it on {}, the key as before {}), left out {} ({} the same off and on, {} violations), \
         unaccounted {unaccounted}; planted caught {} (admitted and changed), admitted the same {}; looped {} left {} by the pass; \
         not translated off {}; translation thread-s: whole book off {:.1} (the key as before), admitted on {:.1} (the per-program key), \
         as wall at {} jobs {:.1} s vs {:.1} s; the admission over the book {:.2} thread-s",
        t.programs,
        jobs,
        wall.as_secs_f64(),
        t.admitted,
        t.undecided,
        t.admitted + t.undecided,
        t.programs,
        t.left_out,
        t.left_out_same,
        t.violations.len(),
        t.planted_caught,
        t.admitted_same,
        looped_after - looped_before,
        left_after - left_before,
        t.untranslated_off,
        t.off_time.as_secs_f64(),
        t.on_admitted_time.as_secs_f64(),
        jobs,
        t.off_time.as_secs_f64() / jobs as f64,
        t.on_admitted_time.as_secs_f64() / jobs as f64,
        t.admission_time.as_secs_f64(),
    );
    assert_eq!(unaccounted, 0, "programs not accounted for");
    assert!(t.programs > 0, "an empty book: nothing exercised");
    assert!(t.left_out > 0, "no program left out of the key: the negative side is not exercised");
    assert!(t.violations.is_empty(), "programs left out of the key that LARP_MESH_LOOP changes (book indices): {:?}", &t.violations[..t.violations.len().min(32)]);
    assert!(t.planted_caught > 0, "no admitted program changed: a planted admission would not be caught (the override did not reach the translation?)");
}

/// The book's reader: records in order, a torn last one ignored.
#[test]
fn book_reads_records_and_stops_at_a_torn_one() {
    let mut b = b"VICPSHD1".to_vec();
    for c in [&b"abc"[..], b"", b"de"] {
        b.extend((c.len() as u32).to_le_bytes());
        b.extend(c);
    }
    b.extend(9u32.to_le_bytes());
    b.extend(b"xy");
    assert_eq!(book(&b), vec![&b"abc"[..], b"", b"de"]);
}
