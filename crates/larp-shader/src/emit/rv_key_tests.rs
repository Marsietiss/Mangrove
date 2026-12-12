//! COMPILE-SPEED-1 over a whole pipeline book: the root-view switches' neutral cache key
//! (`larp-gpu` `shader_cache`, `LARP_CACHE_KEY_RV`) against the translator.
//!
//! - `LARP_CACHE_KEY_BOOK`: a pipeline book, `created-shaders.bin` (read only).
//! - `LARP_CACHE_KEY_JOBS`: translating threads (default 16, the arms' pipeline workers).
//! - `LARP_CACHE_KEY_LIMIT`: at most this many containers.
//!
//! Each container is translated with every root-view switch off, noting whether it is free
//! (`lower::rv_free_begin` / `rv_free_end`: no view of any kind it could read directly), and
//! then under the settings of the 12-12 arms (`SETTINGS`). (a) a free program must translate
//! alike under all of them (`violations`, must be 0): what the neutral key serves; (b) a
//! program that is not free and differs is what a key without the switches would get wrong
//! (`caught`, must be > 0: the comparison sees a difference and the overrides reach the
//! translation). Times: the whole book off (what a new setting translates again today) and
//! the programs that are not free (what it translates with the neutral key).

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::lower;

/// (name, ROOT_VIEWS, DIRECT_CBV, DIRECT_BUFFERS, DIRECT_ALONE, DIRECT_BUFFERS_SRV)
const SETTINGS: [(&str, bool, bool, bool, bool, bool); 4] = [
    ("off", false, false, false, false, false),
    ("one5: ROOT_VIEWS CBV BUFFERS", true, true, true, false, false),
    ("rv2-arm1: ROOT_VIEWS BUFFERS", true, false, true, false, false),
    ("rv2-arm2: ROOT_VIEWS CBV BUFFERS BUFFERS_SRV", true, true, true, false, true),
];

fn under<R>(s: (&str, bool, bool, bool, bool, bool), f: impl FnOnce() -> R) -> R {
    let was = (
        lower::TEST_ROOT_VIEWS.replace(Some(s.1)),
        lower::TEST_DIRECT_CBV.replace(Some(s.2)),
        lower::TEST_DIRECT_BUFFERS.replace(Some(s.3)),
        lower::TEST_DIRECT_ALONE.replace(Some(s.4)),
        lower::TEST_DIRECT_BUFFERS_SRV.replace(Some(s.5)),
    );
    let r = f();
    lower::TEST_ROOT_VIEWS.set(was.0);
    lower::TEST_DIRECT_CBV.set(was.1);
    lower::TEST_DIRECT_BUFFERS.set(was.2);
    lower::TEST_DIRECT_ALONE.set(was.3);
    lower::TEST_DIRECT_BUFFERS_SRV.set(was.4);
    r
}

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
    free: usize,
    not_free: usize,
    untranslated: usize,
    free_same: usize,
    violations: Vec<usize>,
    caught: usize,
    not_free_same: usize,
    off_time: Duration,
    not_free_off_time: Duration,
}

#[test]
#[ignore = "a title's pipeline book named by LARP_CACHE_KEY_BOOK: run by hand"]
fn rv_neutral_key_over_the_book() {
    let path = std::env::var("LARP_CACHE_KEY_BOOK").expect("LARP_CACHE_KEY_BOOK names created-shaders.bin");
    let bytes = std::fs::read(&path).expect("read the book");
    let mut containers = book(&bytes);
    let mut seen = std::collections::HashSet::new();
    containers.retain(|c| seen.insert(blake3::hash(c)));
    if let Some(limit) = std::env::var("LARP_CACHE_KEY_LIMIT").ok().and_then(|v| v.parse().ok()) {
        containers.truncate(limit);
    }
    let jobs: usize = std::env::var("LARP_CACHE_KEY_JOBS").ok().and_then(|v| v.parse().ok()).unwrap_or(16).max(1);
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
                    lower::rv_free_begin();
                    let off = under(SETTINGS[0], || super::translate(c).map_err(|e| e.to_string()));
                    let free = lower::rv_free_end() == Some(true);
                    let took = t.elapsed();
                    mine.off_time += took;
                    if off.is_err() {
                        mine.untranslated += 1;
                        continue;
                    }
                    let same = SETTINGS[1..].iter().all(|&s| under(s, || super::translate(c).map_err(|e| e.to_string())) == off);
                    if free {
                        mine.free += 1;
                        if same { mine.free_same += 1 } else { mine.violations.push(i) }
                    } else {
                        mine.not_free += 1;
                        mine.not_free_off_time += took;
                        if same { mine.not_free_same += 1 } else { mine.caught += 1 }
                    }
                }
                let mut all = tally.lock().unwrap();
                all.programs += mine.programs;
                all.free += mine.free;
                all.not_free += mine.not_free;
                all.untranslated += mine.untranslated;
                all.free_same += mine.free_same;
                all.violations.extend(mine.violations);
                all.caught += mine.caught;
                all.not_free_same += mine.not_free_same;
                all.off_time += mine.off_time;
                all.not_free_off_time += mine.not_free_off_time;
            });
        }
    });
    let wall = began.elapsed();
    let t = tally.into_inner().unwrap();
    let unaccounted = t.programs as i64 - (t.free + t.not_free + t.untranslated) as i64;
    eprintln!(
        "rv key book: {} programs ({} jobs, {:.1} s wall for {} settings); free {} ({} the same under every setting, {} violations), \
         not free {} ({} changed by a setting = caught, {} the same), not translated {}, unaccounted {unaccounted}; translation \
         thread-s: whole book {:.1} (a new root-view setting today), not free only {:.1} (with LARP_CACHE_KEY_RV), as wall at {} jobs \
         {:.1} s vs {:.1} s",
        t.programs,
        jobs,
        wall.as_secs_f64(),
        SETTINGS.len(),
        t.free,
        t.free_same,
        t.violations.len(),
        t.not_free,
        t.caught,
        t.not_free_same,
        t.untranslated,
        t.off_time.as_secs_f64(),
        t.not_free_off_time.as_secs_f64(),
        jobs,
        t.off_time.as_secs_f64() / jobs as f64,
        t.not_free_off_time.as_secs_f64() / jobs as f64,
    );
    assert_eq!(unaccounted, 0);
    assert!(t.violations.is_empty(), "free programs that differ under a setting (first 20): {:?}", &t.violations[..t.violations.len().min(20)]);
    assert!(t.caught > 0, "no program changed by a setting: the overrides did not reach the translation");
}
