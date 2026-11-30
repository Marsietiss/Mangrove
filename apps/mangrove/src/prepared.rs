//! Has this cache made the pipelines of the chosen setup before? Read from
//! the run folders the launchers leave in `bvh-runs\`: no marker file, no
//! change to the game. File reads only (std), no window code.
//!
//! What decides it (MEASURED 30 Nov, one PC): a first start with ray-traced
//! lighting (`rt`) on a cache that seven runs without it had filled made 453
//! pipelines on the driver; 441 of them were the ray-tracing resolve and
//! structure-builder programs that a run without `rt` never makes. Frames
//! were held up to 20 s and the last pipeline was made 2 min 56 s after the
//! world came up. The console mode of that run (x, after runs in s only)
//! added 11 pipelines to the cache's book. So readiness is kept per lighting
//! (with or without `rt`), not per console mode.
//!
//! A run counts once its log shows the world (the first draw under the
//! sample mask, logged by every run that reached it: 3 of 3 within 0.3 s of
//! the frame with 1,286-1,331 first binds) and, after that, an empty pipeline
//! queue (`host pipelines all made`). A warm-up (Warm-mangrove.cmd) counts
//! once it ended with exit 0: it makes every pipeline earlier runs asked for,
//! the ray-tracing resolve ones included, with or without `rt` (into the
//! graphics driver's cache; NOT MEASURED yet: how much shorter the next start
//! is after it).

use std::io::Read;
use std::path::Path;

/// Logged at the first draw under the console's sample mask: the world is up.
pub const WORLD: &str = "sample-mask draws so far";
/// Logged each time the pipeline queue runs empty.
pub const DRAINED: &str = "host pipelines all made";
/// The cache's book of every pipeline the title created (it stays local).
pub const BOOK: &str = r"pipelines\known-pipelines.bin";
/// Bytes of one log read at most (the evidence comes in the first minutes).
pub const LOG_LIMIT: u64 = 64 << 20;
/// Logs read at most in one look (newest first).
pub const MAX_LOGS: usize = 8;

/// The setups the cache is known to have made pipelines for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Made {
    /// A run reached the world and made all it asked for (any lighting).
    pub plain: bool,
    /// The same, by a run with ray-traced lighting.
    pub rt: bool,
    /// A warm-up ended with exit 0.
    pub warmed: bool,
}

impl Made {
    /// A run with `rt` needs its own pipelines; one without needs any run's.
    pub fn ready(&self, rt: bool) -> bool {
        self.warmed || self.rt || (!rt && self.plain)
    }
}

/// The amber line under the Runs line, and whether a warm-up can help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: &'static str,
    pub warm: bool,
}

pub const NEW_CACHE: &str =
    "First start with this cache: its pipelines are made while the game runs, so the start stutters for some minutes.";
pub const RT_FIRST: &str = "Ray-traced lighting has not reached the world with this cache yet: its first start makes about 450 more pipelines and stutters for some minutes.";
pub const PLAIN_FIRST: &str = "No run has reached the world with this cache yet: the first one makes the rest of its pipelines and may stutter for some minutes.";

/// What to say before a start with (`rt`) or without ray-traced lighting.
/// `book`: the cache holds a pipeline book (a warm-up needs one; an empty
/// cache has nothing to warm up).
pub fn note(book: bool, made: Made, rt: bool) -> Option<Note> {
    if made.ready(rt) {
        return None;
    }
    if !book {
        return Some(Note { text: NEW_CACHE, warm: false });
    }
    Some(Note { text: if rt { RT_FIRST } else { PLAIN_FIRST }, warm: true })
}

/// `NAME=value` of an `env.txt` (the launchers' `set > env.txt`).
pub fn env_value<'a>(env: &'a str, name: &str) -> Option<&'a str> {
    env.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='))
}

/// The last two parts of a folder path, lower case (`bvh-runs\cache-0.4.5`),
/// after `.` and `..` are folded: every launcher sets its cache as
/// `%W%\bvh-runs\<name>` and the run folders sit in that same `bvh-runs\`,
/// so these two name it whatever spelling the release path had.
pub fn cache_key(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split(['\\', '/']) {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let n = parts.len();
    (n >= 2).then(|| format!("{}\\{}", parts[n - 2], parts[n - 1]).to_ascii_lowercase())
}

/// Of a run's `env.txt`: its cache (as [`cache_key`]) and whether it had
/// ray-traced lighting (`VICTORY_BVH_BUILDER=1`, what `rt` sets).
pub fn run_setup(env: &str) -> Option<(String, bool)> {
    let cache = cache_key(env_value(env, "VICTORY_CACHE_DIR")?.trim())?;
    let rt = env_value(env, "VICTORY_BVH_BUILDER").map(str::trim) == Some("1");
    Some((cache, rt))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let last = hay.len().checked_sub(needle.len())?;
    let mut at = 0;
    while at <= last {
        at += hay[at..=last].iter().position(|&b| b == first)?;
        if &hay[at + 1..at + needle.len()] == rest {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// Whether a run log shows the world ([`WORLD`]) and after it an empty
/// queue ([`DRAINED`]). Reads at most `limit` bytes, in pieces.
pub fn reached_world_and_drained(mut r: impl Read, limit: u64) -> bool {
    let needles = [WORLD.as_bytes(), DRAINED.as_bytes()];
    let mut stage = 0;
    let mut buf = vec![0u8; 1 << 20];
    let (mut keep, mut total) = (0usize, 0u64);
    loop {
        let n = match r.read(&mut buf[keep..]) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        total += n as u64;
        let end = keep + n;
        let mut from = 0;
        while stage < needles.len() {
            match find(&buf[from..end], needles[stage]) {
                Some(at) => {
                    from += at + needles[stage].len();
                    stage += 1;
                }
                None => break,
            }
        }
        if stage == needles.len() {
            return true;
        }
        if total >= limit {
            return false;
        }
        // Keep the tail that may hold the start of the needle looked for.
        let carry = (needles[stage].len() - 1).min(end - from);
        buf.copy_within(end - carry..end, 0);
        keep = carry;
    }
}

fn read_small(p: &Path) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    (b.len() <= 1 << 20).then(|| String::from_utf8_lossy(&b).into_owned())
}

/// Whether the cache folder holds a pipeline book.
pub fn has_book(cache: &Path) -> bool {
    std::fs::metadata(cache.join(BOOK)).is_ok_and(|m| m.len() > 0)
}

/// What the run folders in `runs` (newest first) say of the cache `cache`
/// ([`cache_key`]). `play`: the Play launchers' run folder suffixes; `warm`:
/// the warm-up's. At most [`MAX_LOGS`] logs are read.
pub fn scan(runs: &Path, cache: &str, play: &[String], warm: &str) -> Made {
    let mut names: Vec<String> = std::fs::read_dir(runs)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort_unstable_by(|a, b| b.cmp(a));
    let mut made = Made::default();
    let mut logs = 0;
    for name in &names {
        if made.warmed || (made.plain && made.rt) {
            break;
        }
        let is_warm = !warm.is_empty() && crate::runinfo::is_run_leaf(name, warm);
        let is_play = play.iter().any(|s| crate::runinfo::is_run_leaf(name, s));
        if !is_warm && !is_play {
            continue;
        }
        let dir = runs.join(name);
        let Some((key, rt)) = read_small(&dir.join("env.txt")).as_deref().and_then(run_setup) else { continue };
        if key != cache {
            continue;
        }
        if is_warm {
            let exit = read_small(&dir.join("exit.txt")).and_then(|t| crate::runinfo::parse_exit(&t));
            made.warmed |= exit == Some(0);
            continue;
        }
        if (made.plain && !rt) || (made.rt && rt) || logs >= MAX_LOGS {
            continue;
        }
        logs += 1;
        let Ok(f) = std::fs::File::open(dir.join("victory.log")) else { continue };
        if reached_world_and_drained(f, LOG_LIMIT) {
            made.plain = true;
            made.rt |= rt;
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that hands out at most `n` bytes a call.
    struct Drip<'a>(&'a [u8], usize);
    impl Read for Drip<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(self.1).min(out.len());
            out[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    // Lines as the logs have them, colour codes included.
    const MASKED: &str = "\x1b[2m2026-11-30T21:17:08.551139Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mvictory_gpu::pipeline\x1b[0m\x1b[2m:\x1b[0m sample-mask draws so far \x1b[3mmasked_draws\x1b[0m\x1b[2m=\x1b[0m1\n";
    const ALL_MADE: &str = "2026-11-30T21:20:06.762449Z  INFO victory_gpu::pipeline::make: host pipelines all made made=447 loaded=4506 started_early=2162\n";

    fn log(parts: &[&str]) -> Vec<u8> {
        parts.concat().into_bytes()
    }

    #[test]
    fn the_world_then_an_empty_queue() {
        let filler = "x INFO victory_gpu::host: live perf switches\n".repeat(50_000);
        let yes = log(&[ALL_MADE, &filler, MASKED, &filler, ALL_MADE, &filler]);
        let only_before = log(&[ALL_MADE, &filler, MASKED, &filler]);
        let menus_only = log(&[ALL_MADE, &filler, ALL_MADE]);
        for step in [1, 7, 4096, 1 << 22] {
            assert!(reached_world_and_drained(Drip(&yes, step), u64::MAX), "step {step}");
            assert!(!reached_world_and_drained(Drip(&only_before, step), u64::MAX), "drained only before the world, step {step}");
            assert!(!reached_world_and_drained(Drip(&menus_only, step), u64::MAX), "never reached the world, step {step}");
        }
        assert!(!reached_world_and_drained(Drip(&yes, 4096), 1 << 20), "the read stops at the limit");
        assert!(!reached_world_and_drained(&b""[..], u64::MAX));
    }

    #[test]
    fn needles_split_across_reads_are_found() {
        let text = log(&["ab", MASKED, ALL_MADE]);
        for step in 1..64 {
            assert!(reached_world_and_drained(Drip(&text, step), u64::MAX), "step {step}");
        }
        assert_eq!(find(b"aaab", b"ab"), Some(2));
        assert_eq!(find(b"ab", b"abc"), None);
        assert_eq!(find(b"xyz", b""), None);
    }

    #[test]
    fn readiness_is_per_lighting() {
        let none = Made::default();
        assert_eq!(note(false, none, false), Some(Note { text: NEW_CACHE, warm: false }), "empty cache: nothing to warm up");
        assert_eq!(note(false, none, true), Some(Note { text: NEW_CACHE, warm: false }));
        assert_eq!(note(true, none, false), Some(Note { text: PLAIN_FIRST, warm: true }));
        assert_eq!(note(true, none, true), Some(Note { text: RT_FIRST, warm: true }));
        let plain = Made { plain: true, ..none };
        assert_eq!(note(true, plain, false), None);
        assert_eq!(note(true, plain, true), Some(Note { text: RT_FIRST, warm: true }), "runs without rt never make its pipelines");
        let rt = Made { plain: true, rt: true, ..none };
        assert_eq!(note(true, rt, true), None);
        assert_eq!(note(true, rt, false), None);
        let warmed = Made { warmed: true, ..none };
        assert_eq!(note(true, warmed, true), None, "a warm-up makes the rt ones too");
        assert_eq!(note(true, warmed, false), None);
        for t in [NEW_CACHE, RT_FIRST, PLAIN_FIRST] {
            assert!(t.len() <= 150 && t.is_ascii(), "{t}: fits two lines of the note");
            // One PC's minutes are not promised to every PC.
            assert!(t.contains("some minutes") && !t.contains(" min ") && !t.contains(" s "), "{t}");
        }
    }

    #[test]
    fn env_lines_and_cache_names() {
        let env = "PATH=C:\\x\r\nVICTORY_BVH_BUILDER=1\r\nVICTORY_CACHE_DIR=C:\\R & D\\play-coolfox\\..\\bvh-runs\\cache-0.4.5\r\nVICTORY_CACHE_DIR_X=no\r\n";
        assert_eq!(env_value(env, "VICTORY_CACHE_DIR"), Some("C:\\R & D\\play-coolfox\\..\\bvh-runs\\cache-0.4.5"));
        assert_eq!(run_setup(env), Some(("bvh-runs\\cache-0.4.5".to_string(), true)));
        let plain = "VICTORY_CACHE_DIR=C:\\R\\bvh-runs\\Cache-0.4.5\nVICTORY_BVH_BUILDER=\n";
        assert_eq!(run_setup(plain), Some(("bvh-runs\\cache-0.4.5".to_string(), false)));
        assert_eq!(run_setup("VICTORY_BVH_BUILDER=1\n"), None, "no cache line: not counted");
        assert_eq!(cache_key(r"C:\R\play-coolfox\..\bvh-runs\cache-0.4.5\").as_deref(), Some(r"bvh-runs\cache-0.4.5"));
        assert_eq!(cache_key("C:/R/./bvh-runs/cache-0.4.5").as_deref(), Some(r"bvh-runs\cache-0.4.5"));
        assert_eq!(cache_key("cache"), None);
    }
}
