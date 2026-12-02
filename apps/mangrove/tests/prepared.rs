//! The pipeline note's reading of run folders (prepared.rs) on made-up
//! bvh-runs\ folders: which runs count, for which lighting, for which cache.

use mangrove::prepared::{self, Made};
use std::path::{Path, PathBuf};

const S: &str = "-mangrove-series-s-play";
const X: &str = "-mangrove-series-x-play";
const WARM: &str = "-mangrove-warm";
const MASKED: &str = "2026-11-30T21:17:08Z  INFO victory_gpu::pipeline: sample-mask draws so far masked_draws=1\n";
const ALL_MADE: &str = "2026-11-30T21:20:06Z  INFO victory_gpu::pipeline::make: host pipelines all made made=447\n";

fn runs(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("prepared").join(name).join("bvh-runs");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A run folder as the launchers leave it: env.txt (cache, rt), the log, exit.txt.
fn run(runs: &Path, leaf: &str, cache: &str, rt: bool, log: Option<&str>, exit: Option<i32>) {
    let d = runs.join(leaf);
    std::fs::create_dir_all(&d).unwrap();
    let env = format!(
        "PATH=C:\\Windows\r\nVICTORY_BVH_BUILDER={}\r\nVICTORY_CACHE_DIR=C:\\R & D (x86)\\play-coolfox\\..\\bvh-runs\\{cache}\r\n",
        if rt { "1" } else { "" }
    );
    std::fs::write(d.join("env.txt"), env).unwrap();
    if let Some(log) = log {
        std::fs::write(d.join("victory.log"), log).unwrap();
    }
    if let Some(code) = exit {
        std::fs::write(d.join("exit.txt"), format!("exit {code} \r\n")).unwrap();
    }
}

fn play() -> Vec<String> {
    vec![S.to_string(), X.to_string()]
}

const CACHE: &str = r"bvh-runs\cache-0.4.5";

#[test]
fn plain_runs_do_not_make_the_ray_tracing_pipelines() {
    let d = runs("plain");
    let world = format!("{ALL_MADE}{MASKED}{ALL_MADE}");
    run(&d, &format!("20261130-210139{S}"), "cache-0.4.5", false, Some(&world), Some(0));
    run(&d, &format!("20261130-230454{S}"), "cache-0.4.5", false, Some(&world), Some(0));
    let made = prepared::scan(&d, CACHE, &play(), WARM);
    assert_eq!(made, Made { plain: true, rt: false, warmed: false });
    assert!(made.ready(false) && !made.ready(true));
    // The first run with rt that reached the world and drained: both made.
    run(&d, &format!("20261130-231622{X}"), "cache-0.4.5", true, Some(&world), Some(0));
    assert_eq!(prepared::scan(&d, CACHE, &play(), WARM), Made { plain: true, rt: true, warmed: false });
}

#[test]
fn a_run_counts_only_once_it_reached_the_world_and_drained() {
    let d = runs("world");
    // rt run closed in the menus; another closed right after entry, before its queue ran empty.
    run(&d, &format!("20261130-200000{X}"), "cache-0.4.5", true, Some(ALL_MADE), Some(0));
    run(&d, &format!("20261130-200100{X}"), "cache-0.4.5", true, Some(&format!("{ALL_MADE}{MASKED}")), None);
    // An rt run of another cache (an older version's) did it all.
    run(&d, &format!("20261130-200200{X}"), "cache-0.4.0", true, Some(&format!("{MASKED}{ALL_MADE}")), Some(0));
    // No env.txt at all, or no log: not counted.
    std::fs::create_dir_all(d.join(format!("20261130-200300{X}"))).unwrap();
    run(&d, &format!("20261130-200400{S}"), "cache-0.4.5", false, None, Some(0));
    // Not a run folder of these launchers.
    run(&d, "cache-0.4.5", "cache-0.4.5", true, Some(&format!("{MASKED}{ALL_MADE}")), Some(0));
    assert_eq!(prepared::scan(&d, CACHE, &play(), WARM), Made::default());
    assert_eq!(prepared::note(true, Made::default(), true).map(|n| n.text), Some(prepared::RT_FIRST));
}

#[test]
fn a_finished_warm_up_counts_for_both_and_a_failed_one_does_not() {
    let d = runs("warm");
    run(&d, &format!("20261130-220000{WARM}"), "cache-0.4.5", true, None, Some(1));
    run(&d, &format!("20261130-220500{WARM}"), "cache-0.4.5", false, None, None);
    assert!(!prepared::scan(&d, CACHE, &play(), WARM).warmed, "exit 1, or stopped (no exit.txt)");
    run(&d, &format!("20261130-210000{WARM}"), "cache-0.4.5", false, None, Some(0));
    let made = prepared::scan(&d, CACHE, &play(), WARM);
    assert!(made.warmed, "an older warm-up that ended with exit 0 still counts");
    assert!(made.ready(true) && made.ready(false));
}

#[test]
fn the_book_is_what_a_warm_up_needs() {
    let d = runs("book");
    let cache = d.join("cache-0.4.5");
    assert!(!prepared::has_book(&cache));
    std::fs::create_dir_all(cache.join("pipelines")).unwrap();
    std::fs::write(cache.join(prepared::BOOK), b"").unwrap();
    assert!(!prepared::has_book(&cache), "an empty book is none");
    std::fs::write(cache.join(prepared::BOOK), b"\x10\0\0\0").unwrap();
    assert!(prepared::has_book(&cache));
    assert_eq!(prepared::cache_key(&cache.to_string_lossy()).as_deref(), Some(CACHE));
}
