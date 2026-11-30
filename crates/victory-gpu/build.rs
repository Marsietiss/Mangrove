//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything; and writes the switch index
//! (`src/switches.rs`) from the switches declared in `src`.

use std::path::{Path, PathBuf};

#[path = "src/switches/scan.rs"]
mod scan;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={}", hash.finalize().to_hex());

    switch_index(&here);
}

/// The frozen order (`switch-order.txt`): the names of `section`.
fn frozen(text: &str, section: &str) -> Vec<String> {
    let mut on = false;
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            on = line == format!("[{section}]");
        } else if on && !line.is_empty() && !line.starts_with('#') {
            out.push(line.to_string());
        }
    }
    out
}

/// `items` (name, anything) in the frozen order of `section`, the others
/// after, by name.
fn ordered<T: Clone>(items: &[(String, T)], order: &[String]) -> Vec<T> {
    let place = |name: &str| order.iter().position(|o| o == name).unwrap_or(usize::MAX);
    let mut sorted: Vec<&(String, T)> = items.iter().collect();
    sorted.sort_by(|a, b| place(&a.0).cmp(&place(&b.0)).then_with(|| a.0.cmp(&b.0)));
    sorted.into_iter().map(|(_, t)| t.clone()).collect()
}

/// Writes `$OUT_DIR/switch_index.rs` (`crate::switches::PORT` and `LAUNCH`)
/// and `$OUT_DIR/perf_all.rs` (`crate::perf::ALL`) from the declarations in
/// `src`. A declaration the index cannot take stops the build, said.
fn switch_index(here: &Path) {
    let src = here.join("src");
    let order_file = here.join("switch-order.txt");
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed={}", order_file.display());
    let order = std::fs::read_to_string(&order_file).unwrap_or_default();
    let (port_order, perf_order) = (frozen(&order, "port"), frozen(&order, "perf"));

    let mut errors = Vec::new();
    // (switch name, (kind, path to the static)) and launch variables.
    let mut switches: Vec<(String, (scan::Kind, String))> = Vec::new();
    let mut launch: Vec<(String, String)> = Vec::new();
    let mut vars: Vec<(String, String)> = Vec::new();
    for (rel, scanned) in scan::scan_crate(&src) {
        for e in &scanned.errors {
            errors.push(format!("src/{rel}: {e}"));
        }
        for line in &scanned.old_tables {
            errors.push(format!(
                "src/{rel}:{line}: a hand-kept switch table (perf::ALL / modmenu::SWITCHES of before the index): \
                 these are written from the declarations now; drop the table (and its length), keep the switch's \
                 `static`, which the index takes as it is"
            ));
        }
        for d in &scanned.decls {
            let at = format!("src/{rel}:{}", d.line);
            match d.kind {
                scan::Kind::Live | scan::Kind::Custom => {
                    let path = format!("{}::{}", scan::module_path(&rel), d.ident);
                    if let Some((_, (_, other))) = switches.iter().find(|(n, _)| *n == d.name) {
                        errors.push(format!("{at}: switch {:?} is declared twice ({other} too)", d.name));
                    }
                    switches.push((d.name.clone(), (d.kind, path)));
                    vars.push((d.var.clone(), at));
                }
                scan::Kind::Launch => {
                    launch.push((
                        d.var.clone(),
                        format!(
                            "crate::switches::LaunchVar {{ var: \"{}\", default: \"{}\", what: \"{}\", file: \"{rel}\" }}",
                            d.var, d.default, d.what
                        ),
                    ));
                    vars.push((d.var.clone(), at));
                }
            }
        }
    }
    vars.sort();
    for pair in vars.windows(2) {
        if pair[0].0 == pair[1].0 && pair[0].0.starts_with("VICTORY_") {
            errors.push(format!("{} is declared twice: {} and {}", pair[0].0, pair[0].1, pair[1].1));
        }
    }
    if !errors.is_empty() {
        panic!("the switch index (src/switches.rs) cannot take these declarations:\n{}", errors.join("\n"));
    }

    let entries: Vec<(String, String)> = switches
        .iter()
        .map(|(name, (kind, path))| {
            let variant = if *kind == scan::Kind::Live { "Live" } else { "Custom" };
            (name.clone(), format!("crate::switches::Entry::{variant}(&{path})"))
        })
        .collect();
    let port = ordered(&entries, &port_order);
    let lives: Vec<(String, String)> = switches
        .iter()
        .filter(|(_, (kind, _))| *kind == scan::Kind::Live)
        .map(|(name, (_, path))| (name.clone(), format!("&{path}")))
        .collect();
    let perf = ordered(&lives, &perf_order);
    launch.sort();
    let launch: Vec<String> = launch.into_iter().map(|(_, l)| l).collect();

    let list = |items: &[String]| items.iter().map(|i| format!("    {i},\n")).collect::<String>();
    let index = format!(
        "// Written by build.rs from the declarations in src: not to be edited (see src/switches.rs).\n\n\
         /// Every live switch: the control port's `list_switches` and the menu's table, in that order.\n\
         pub(crate) static PORT: [crate::switches::Entry; {}] = [\n{}];\n\n\
         /// This crate's launch variables, by name.\n\
         pub(crate) static LAUNCH: [crate::switches::LaunchVar; {}] = [\n{}];\n",
        port.len(),
        list(&port),
        launch.len(),
        list(&launch),
    );
    let perf_all = format!(
        "// Written by build.rs from the declarations in src: not to be edited (see src/switches.rs).\n\n\
         /// Every live switch of this kind, in the menu's order (the Advanced page, the frame line,\n\
         /// `get_stats`): frozen in switch-order.txt, any other after them by name.\n\
         pub(crate) static ALL: [&Live; {}] = [\n{}];\n",
        perf.len(),
        list(&perf),
    );
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    for (name, text) in [("switch_index.rs", index), ("perf_all.rs", perf_all)] {
        let path = out.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&path, text).expect("the switch index");
        }
    }
}
