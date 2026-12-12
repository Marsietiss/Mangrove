//! One tracing setup for every binary.
//!
//! Filter with `LARP_LOG` (falls back to `RUST_LOG`), e.g.
//! `LARP_LOG=larp_loader=trace,info`. A plain release build logs info
//! and above whatever the filter asks for; a build with the `diagnostics`
//! feature can log every level and by default logs the layer's own debug
//! lines too.
//!
//! # Levels
//!
//! - `error`: something failed and has consequences the layer cannot
//!   cover (the device is removed, a call with no fallback fails).
//! - `warn`: something went wrong or is not supported and the layer fell
//!   back in a way that may show (a feature refused, a file missing, a view
//!   left null). Once per kind, with a count if it repeats; never for an
//!   expected event.
//! - `info`, what a release build shows: what is running (build, console,
//!   title, device, the settings and switches in effect, the upscaler),
//!   milestones (the world is running, the title exited), and the periodic
//!   frame line with the presents' timing. A few dozen lines at the start,
//!   then a few lines each report.
//! - `debug`, what a diagnostics build shows: the periodic reports of
//!   counters, once-per-kind notes, the debugging switches' states, and
//!   events that come at most a few hundred times a run.
//! - `trace`: one line per object, call or frame beyond that; shown only
//!   when `LARP_LOG` asks for it.
//!
//! # Form
//!
//! - A message starts with its subject and a colon (`copy queue: ...`,
//!   `pipelines: ...`): the thing it is about, in plain words, not the
//!   module, which the target already names.
//! - Then what happened, in plain words. A report says what it counts and
//!   over what (`per frame`, `since the last line`).
//! - Every number has a label and a unit (`sent 12.3 MB/frame`,
//!   `waited 0.4 ms`); identifiers are fields (`hash=...`).
//! - No history and no commentary: no "as before", run names, or why the
//!   code is as it is. That is for comments.
//! - A count that shows a wrong premise when it is not 0 says `expected 0`.
//! - A long report continues on lines indented two spaces; no line much
//!   past 200 characters.

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The filter without `LARP_LOG`: info, and in a diagnostics build the
/// debug lines of the layer's own crates (every target starting `larp`).
const DEFAULT: &str = if cfg!(feature = "diagnostics") {
    "info,larp=debug"
} else {
    "info"
};

pub fn init() {
    let filter = filter(
        std::env::var("LARP_LOG").ok(),
        std::env::var("RUST_LOG").ok(),
    );
    let cap = async_cap(std::env::var("LARP_LOG_ASYNC").ok().as_deref(), std::env::var("LARP_LOG_ASYNC_MB").ok().as_deref());
    let writer = match cap {
        Some(bytes) => {
            let shared = start_async(bytes);
            BoxMakeWriter::new(move || Line(shared))
        }
        None => BoxMakeWriter::new(std::io::stderr),
    };
    let _ = tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(true).with_writer(writer))
        .try_init();
    if let Some(bytes) = cap {
        tracing::info!(
            cap_mb = bytes >> 20,
            "log: lines go to a buffer of {} MB written by a thread of its own (LARP_LOG_ASYNC=1): a write to the log \
             file that waits for the disk no longer holds the thread that logs; a full buffer drops lines, counted",
            bytes >> 20
        );
    }
}

// ---------------------------------------------------------------------------
// LARP_LOG_ASYNC=1 (STREAM-HELP-1): the log written by a thread of its own.
// ---------------------------------------------------------------------------
//
// With the default writer every line is a synchronous write to stderr under
// std's stderr lock. The launcher sends stderr to a file; under heavy paging
// that write waited over a second (user streaming run 12-11, stall dumps at
// 14:17: a list worker inside `NtWriteFile` holding the lock, the title's
// present thread and two list workers waiting for it in `write_all`, no
// present for over 1 s). Here a line is copied into a buffer under a short
// lock and a thread of ours writes the buffer out; nothing that logs waits
// for the disk. A line that does not fit the buffer (`LARP_LOG_ASYNC_MB`,
// default 64) is dropped and counted, and the writer says how many once it
// has room. At process exit and before a panic's message the buffer is
// written out by the thread that ends the process (the writer thread may
// have been ended by then).

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Condvar, Mutex};
use tracing_subscriber::fmt::writer::BoxMakeWriter;

/// The buffer of lines not yet written, and the counts of the lines that
/// did not fit.
#[derive(Default)]
struct Pending {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    dropped_lines: u64,
    dropped_bytes: u64,
    /// Lines that went through, the most bytes waiting at once.
    taken: u64,
    peak_bytes: usize,
}

pub(crate) struct Shared {
    pending: Mutex<Pending>,
    ready: Condvar,
    cap: usize,
}

/// The cap (bytes) `LARP_LOG_ASYNC` and `LARP_LOG_ASYNC_MB` ask for: `None`
/// unless `LARP_LOG_ASYNC=1` (the old writer).
fn async_cap(on: Option<&str>, mb: Option<&str>) -> Option<usize> {
    on.is_some_and(|v| v.trim() == "1").then(|| {
        let mb = mb.and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(64).clamp(1, 4096);
        mb << 20
    })
}

static SHARED: std::sync::OnceLock<&'static Shared> = std::sync::OnceLock::new();

fn start_async(cap: usize) -> &'static Shared {
    let shared: &'static Shared =
        SHARED.get_or_init(|| Box::leak(Box::new(Shared { pending: Mutex::new(Pending::default()), ready: Condvar::new(), cap })));
    let spawned = std::thread::Builder::new().name("larp-log".into()).spawn(move || {
        loop {
            let (lines, dropped) = shared.wait_take();
            write_out(&mut std::io::stderr().lock(), &lines, dropped);
        }
    });
    if spawned.is_err() {
        // No writer thread: every line is written by the thread that logs
        // (as without the switch), through the same buffer.
        shared.pending.lock().unwrap_or_else(|e| e.into_inner()).taken = u64::MAX;
    }
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_exit() {
        flush();
    }
    // SAFETY: registers a plain function with the CRT's exit table.
    unsafe {
        atexit(at_exit);
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        flush();
        previous(info);
    }));
    shared
}

impl Shared {
    /// Queues one line (one event's text): never waits for the disk. A
    /// line over the buffer's room is dropped and counted.
    fn push(&self, line: &[u8]) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if p.bytes + line.len() > self.cap && !p.lines.is_empty() {
            p.dropped_lines += 1;
            p.dropped_bytes += line.len() as u64;
            return;
        }
        p.bytes += line.len();
        p.peak_bytes = p.peak_bytes.max(p.bytes);
        p.lines.push_back(line.to_vec());
        let inline = p.taken == u64::MAX;
        drop(p);
        if inline {
            let (lines, dropped) = self.take();
            write_out(&mut std::io::stderr().lock(), &lines, dropped);
        } else {
            self.ready.notify_one();
        }
    }

    /// Everything waiting, and the drops since the last take.
    fn take(&self) -> (Vec<Vec<u8>>, (u64, u64)) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        Self::take_locked(&mut p)
    }

    fn take_locked(p: &mut Pending) -> (Vec<Vec<u8>>, (u64, u64)) {
        let lines: Vec<Vec<u8>> = p.lines.drain(..).collect();
        p.bytes = 0;
        if p.taken != u64::MAX {
            p.taken += lines.len() as u64;
        }
        let dropped = (std::mem::take(&mut p.dropped_lines), std::mem::take(&mut p.dropped_bytes));
        (lines, dropped)
    }

    fn wait_take(&self) -> (Vec<Vec<u8>>, (u64, u64)) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        while p.lines.is_empty() && p.dropped_lines == 0 {
            p = self.ready.wait(p).unwrap_or_else(|e| e.into_inner());
        }
        Self::take_locked(&mut p)
    }
}

fn write_out(out: &mut dyn Write, lines: &[Vec<u8>], (dropped, dropped_bytes): (u64, u64)) {
    for l in lines {
        let _ = out.write_all(l);
    }
    if dropped > 0 {
        let _ = writeln!(
            out,
            "log: {dropped} lines ({dropped_bytes} bytes) dropped: the buffer of LARP_LOG_ASYNC_MB was full while the \
             writer waited for the file"
        );
    }
    let _ = out.flush();
}

/// Writes out every buffered line on this thread (process exit, a panic).
/// Nothing without `LARP_LOG_ASYNC=1`.
pub fn flush() {
    if let Some(shared) = SHARED.get() {
        let (lines, dropped) = shared.take();
        write_out(&mut std::io::stderr().lock(), &lines, dropped);
    }
}

/// The buffer's counts for a report: lines written through it, lines and
/// bytes dropped (since the last take), the most bytes waiting at once.
pub fn async_counts() -> Option<(u64, u64, usize)> {
    SHARED.get().map(|s| {
        let p = s.pending.lock().unwrap_or_else(|e| e.into_inner());
        (p.taken, p.dropped_lines, p.peak_bytes)
    })
}

/// One event's writer: its text goes into the buffer.
struct Line(&'static Shared);

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.push(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The filter `LARP_LOG`'s value asks for, else `RUST_LOG`'s, else
/// [`DEFAULT`]. Surrounding whitespace goes, as cmd keeps it (`set
/// LARP_LOG=info && ...` stores `"info "`, which the filter would read as a
/// target named `info `), and an empty value is as unset (the filter reads
/// it as no level at all, not even errors).
fn filter(larp: Option<String>, rust: Option<String>) -> EnvFilter {
    [larp, rust]
        .into_iter()
        .flatten()
        .map(|v| v.trim().to_owned())
        .find(|v| !v.is_empty())
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(DEFAULT))
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT, filter};
    use tracing_subscriber::filter::LevelFilter;

    fn read(larp: Option<&str>, rust: Option<&str>) -> String {
        filter(larp.map(str::to_owned), rust.map(str::to_owned)).to_string()
    }

    #[test]
    fn an_empty_value_is_as_unset() {
        assert_eq!(read(Some(""), None), DEFAULT);
        assert_eq!(read(Some("  "), None), DEFAULT);
        assert_eq!(read(Some(""), Some("warn")), "warn");
        let off = filter(Some(String::new()), None).max_level_hint();
        assert_ne!(
            off,
            Some(LevelFilter::OFF),
            "an empty LARP_LOG must not silence every line"
        );
    }

    #[test]
    fn the_spaces_cmd_keeps_are_not_part_of_the_filter() {
        assert_eq!(read(Some("info "), None), "info");
        assert_eq!(
            read(Some("larp_loader=trace,info "), None),
            "larp_loader=trace,info"
        );
        assert_eq!(read(None, Some(" debug\r")), "debug");
    }

    #[test]
    fn the_async_writer_is_off_unless_one_and_its_cap_is_megabytes() {
        use super::async_cap;
        assert_eq!(async_cap(None, None), None);
        assert_eq!(async_cap(Some("0"), Some("8")), None);
        assert_eq!(async_cap(Some("yes"), None), None);
        assert_eq!(async_cap(Some(" 1 "), None), Some(64 << 20));
        assert_eq!(async_cap(Some("1"), Some("8")), Some(8 << 20));
        assert_eq!(async_cap(Some("1"), Some("0")), Some(1 << 20));
    }

    #[test]
    fn a_line_is_queued_without_writing_and_a_full_buffer_drops_and_counts() {
        use super::{Pending, Shared, write_out};
        let shared = Shared { pending: std::sync::Mutex::new(Pending::default()), ready: std::sync::Condvar::new(), cap: 16 };
        shared.push(b"first line\n");
        // (F) the buffer holds 11 of 16 bytes: a 10-byte line does not fit and must be dropped, not written.
        shared.push(b"second ..\n");
        shared.push(b"x\n");
        let (lines, dropped) = shared.take();
        assert_eq!(lines, vec![b"first line\n".to_vec(), b"x\n".to_vec()]);
        assert_eq!(dropped, (1, 10));
        let mut out = Vec::new();
        write_out(&mut out, &lines, dropped);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("first line\nx\n"));
        assert!(text.contains("log: 1 lines (10 bytes) dropped"));
        // A line larger than the whole buffer still goes when nothing waits (never lost for size alone).
        shared.push(&[b'y'; 40]);
        assert_eq!(shared.take().0.len(), 1);
    }

    #[test]
    fn larp_log_wins_over_rust_log() {
        assert_eq!(read(Some("warn"), Some("trace")), "warn");
        assert_eq!(read(None, Some("trace")), "trace");
        assert_eq!(read(None, None), DEFAULT);
    }
}
