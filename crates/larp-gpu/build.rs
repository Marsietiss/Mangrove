//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.
//!
//! LARP-CACHE-KEY-2: also sets `LARP_DESCRIPTION_CODE`, the digest of the code a host
//! pipeline's description (and so its blob's name) follows from, for the warm manifest's
//! identity (`src/pipeline/manifest.rs`) in place of the executable's hash: this crate and
//! the crates it builds on, the lock file, the toolchain, the shaders compiled into it, the
//! profile, target, flags and features. Not `apps/` nor the crates that build on this one.

use std::path::{Path, PathBuf};

#[path = "../larp-shader/src/key_text.rs"]
mod key_text;

/// The crates of this workspace this one builds on (with itself): their every file but
/// those under `tests/` and `target/`.
const CRATES: [&str; 6] = ["larp-gpu", "larp-shader", "larp-pipeline", "larp-core", "larp-formats", "larp-tracy"];
/// Files and folders of the workspace's root that go in too.
const ROOT: [&str; 4] = ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", "shaders/omm"];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            if name != "tests" && name != "target" {
                files(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// `LARP_DESCRIPTION_CODE`: each file by its path under the workspace (`/`-separated),
/// as `key_text` takes it when it is text (bytes as they are otherwise), then the build's
/// profile, target, flags and features.
fn description_code(root: &Path) -> String {
    let mut all = Vec::new();
    for name in CRATES {
        let dir = root.join("crates").join(name);
        println!("cargo:rerun-if-changed={}", dir.display());
        files(&dir, &mut all);
    }
    for name in ROOT {
        let path = root.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_dir() {
            files(&path, &mut all);
        } else {
            all.push(path);
        }
    }
    let mut named: Vec<(String, PathBuf)> = all
        .into_iter()
        .map(|p| (p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/"), p))
        .collect();
    named.sort();/*dl{*/ named.retain(|(n, _)| defer_lists() || !(n == "crates/larp-gpu/src/list/thin.rs" || n.starts_with("crates/larp-gpu/src/list/thin/")));/*}dl*/
    let mut hash = blake3::Hasher::new();
    hash.update(b"LARP-CACHE-KEY-2 description code v1");
    for (name, path) in &named {
        let bytes = std::fs::read(path).unwrap_or_default();/*dl{*/ let bytes = if defer_lists() { bytes } else { off_text(bytes) };/*}dl*/
        let bytes = match String::from_utf8(bytes) {
            Ok(text) => key_text::key_text(&text).into_bytes(),
            Err(e) => e.into_bytes(),
        };
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            k.starts_with("CARGO_FEATURE_")
                || matches!(k.as_str(), "PROFILE" | "OPT_LEVEL" | "DEBUG" | "TARGET" | "CARGO_ENCODED_RUSTFLAGS" | "CARGO_CFG_TARGET_FEATURE")
        })
        .collect();
    env.sort();
    for (k, v) in &env {
        hash.update(&(k.len() as u64).to_le_bytes());
        hash.update(k.as_bytes());
        hash.update(&(v.len() as u64).to_le_bytes());
        hash.update(v.as_bytes());
    }
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    hash.finalize().to_hex().to_string()
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let root = here.join("..").join("..");
    println!("cargo:rustc-env=LARP_DESCRIPTION_CODE={}", description_code(&root));
    println!("cargo:rerun-if-changed=d3d12ma");
    // The directory line covers files added or removed; these name the files
    // compiled below and the header both of them include, so an edit of one
    // reruns the build even where a directory timestamp would not.
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.cpp");
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.h");
    println!("cargo:rerun-if-changed=d3d12ma/shim.cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false)
        .compile("larp_d3d12ma");
}
// dl{
/// `LARP_DEFER_LISTS` (upstream #3863) is compiled in (`--features defer-lists`).
fn defer_lists() -> bool {
    std::env::var_os("CARGO_FEATURE_DEFER_LISTS").is_some()
}

/// Without `defer-lists`, the text the build compiles: the port's parts taken out, so the
/// digest is that of the code before the port (and a warm manifest made by it stays warm).
/// The port lies only in `/*dl{*/ .. /*}dl*/` within a line and in whole lines from one that
/// is `// dl{` or `# dl{` through `// }dl` or `# }dl`; `list::thin` is left out by name.
fn off_text(bytes: Vec<u8>) -> Vec<u8> {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // Not text: as the digest takes it otherwise.
        Err(e) => return e.into_bytes(),
    };
    let (open, close) = (concat!("/*", "dl{*/"), concat!("/*}", "dl*/"));
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        let bare = line.trim();
        if !skipping && (bare == "// dl{" || bare == "# dl{") {
            skipping = true;
            continue;
        }
        if skipping {
            skipping = !(bare == "// }dl" || bare == "# }dl");
            continue;
        }
        let mut rest = line;
        while let Some(a) = rest.find(open) {
            out.push_str(&rest[..a]);
            let after = &rest[a + open.len()..];
            rest = after.find(close).map_or("", |b| &after[b + close.len()..]);
        }
        out.push_str(rest);
    }
    out.into_bytes()
}
// }dl
