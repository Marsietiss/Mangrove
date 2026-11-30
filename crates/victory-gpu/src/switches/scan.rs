//! Reads Rust sources for switch declarations and for the `VICTORY_*` names
//! they read. Plain `std`: the build script includes this file too
//! (`#[path]`), to write the switch index (`crate::switches`), and the
//! tests use it over every crate of the workspace.
//!
//! What counts as a declaration:
//! - a live switch of `crate::perf`'s kind: `pub(crate) static NAME: Live =
//!   Live::new("name", "VICTORY_VAR", choices, "what")` at column 0;
//! - a hand-wired switch: `pub(crate) static NAME: Custom = Custom { name:
//!   "name", var: "VICTORY_VAR", .. }` at column 0;
//! - a launch-only variable: `launch_var!("VICTORY_VAR", "default", "what")`
//!   (`victory_core::launch_var`), anywhere.
//!
//! What counts as a read: a string literal that is a whole `VICTORY_*` name,
//! outside test code (`#[cfg(test)]` items and the modules they declare)
//! and outside comments.
//!
//! The lexer knows comments (nested block comments too), strings, raw
//! strings, byte strings and char literals; it is not a parser, so the rules
//! above are on purpose narrow, and anything that breaks them is said, not
//! guessed at.

#![allow(dead_code)]

use std::collections::BTreeSet;

/// A string literal: its text as written between the quotes, its line
/// (1-based) and the byte offset of its opening quote.
#[derive(Debug, Clone)]
pub struct Lit {
    pub text: String,
    pub line: usize,
    pub at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Live,
    Custom,
    Launch,
}

/// One declaration found.
#[derive(Debug, Clone)]
pub struct Decl {
    pub kind: Kind,
    /// The static's name (`Live`, `Custom`); empty for a launch variable.
    pub ident: String,
    /// The switch's name (`Live`, `Custom`); the variable for a launch one.
    pub name: String,
    pub var: String,
    /// A launch variable's default and help text.
    pub default: String,
    pub what: String,
    pub line: usize,
}

/// A file read.
#[derive(Debug, Default)]
pub struct Scanned {
    pub decls: Vec<Decl>,
    /// `VICTORY_*` names read outside test code, with their lines.
    pub reads: Vec<(String, usize)>,
    /// Modules this file declares under `#[cfg(test)]` (`mod name;`).
    pub test_children: Vec<String>,
    /// The whole file is test code (`#![cfg(test)]`).
    pub all_test: bool,
    /// Declarations the rules do not take, said as such.
    pub errors: Vec<String>,
    /// Lines of hand-kept switch tables of the old kind (`[&Live; N]`,
    /// `[Switch; N]`) outside test code.
    pub old_tables: Vec<usize>,
}

/// `text` with comments and the insides of literals blanked (newlines
/// kept), and its literals.
pub fn lex(text: &str) -> (Vec<u8>, Vec<Lit>) {
    let src = text.as_bytes();
    let mut code = src.to_vec();
    let mut lits = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let blank = |code: &mut Vec<u8>, from: usize, to: usize| {
        for b in &mut code[from..to] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    };
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    while i < src.len() {
        let b = src[i];
        if b == b'\n' {
            line += 1;
            i += 1;
        } else if b == b'/' && src.get(i + 1) == Some(&b'/') {
            let end = src[i..].iter().position(|&c| c == b'\n').map_or(src.len(), |p| i + p);
            blank(&mut code, i, end);
            i = end;
        } else if b == b'/' && src.get(i + 1) == Some(&b'*') {
            let start = i;
            let mut depth = 0;
            while i < src.len() {
                if src[i] == b'/' && src.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if src[i] == b'*' && src.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if src[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            blank(&mut code, start, i.min(src.len()));
        } else if b == b'r' && (i == 0 || !ident(src[i - 1]) || src[i - 1] == b'b') && {
            let mut j = i + 1;
            while src.get(j) == Some(&b'#') {
                j += 1;
            }
            src.get(j) == Some(&b'"')
        } {
            // A raw string: r"..", r#".."#.
            let mut j = i + 1;
            let mut hashes = 0;
            while src[j] == b'#' {
                hashes += 1;
                j += 1;
            }
            let open = j;
            let start_line = line;
            let mut k = open + 1;
            loop {
                if k >= src.len() {
                    break;
                }
                if src[k] == b'"' && src[k + 1..].iter().take(hashes).filter(|&&c| c == b'#').count() == hashes {
                    break;
                }
                if src[k] == b'\n' {
                    line += 1;
                }
                k += 1;
            }
            let end = k.min(src.len());
            lits.push(Lit { text: text[open + 1..end].to_string(), line: start_line, at: open });
            blank(&mut code, open + 1, end);
            i = (end + 1 + hashes).min(src.len());
        } else if b == b'"' {
            let start_line = line;
            let mut k = i + 1;
            while k < src.len() && src[k] != b'"' {
                if src[k] == b'\\' {
                    k += 1;
                }
                if k < src.len() && src[k] == b'\n' {
                    line += 1;
                }
                k += 1;
            }
            let end = k.min(src.len());
            lits.push(Lit { text: text[i + 1..end].to_string(), line: start_line, at: i });
            blank(&mut code, i + 1, end);
            i = end + 1;
        } else if b == b'\'' {
            // A char literal ('x', '\n', '{', '·') or a lifetime ('a).
            let rest = &text[i + 1..];
            let mut chars = rest.char_indices();
            match chars.next() {
                Some((_, '\\')) => {
                    let end = rest.find('\'').map_or(src.len(), |p| i + 1 + p);
                    // '\'' itself: the quote after the backslash.
                    let end = if rest.starts_with("\\'") { i + 3 } else { end };
                    blank(&mut code, i + 1, end);
                    i = end + 1;
                }
                Some((_, c)) => match chars.next() {
                    Some((p, '\'')) => {
                        let _ = c;
                        blank(&mut code, i + 1, i + 1 + p);
                        i = i + 1 + p + 1;
                    }
                    _ => i += 1,
                },
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    (code, lits)
}

/// The byte offset where the item starting at `from` ends: its `;` at depth
/// 0, or the `}` closing its first brace.
pub fn item_end(code: &[u8], from: usize) -> usize {
    let mut depth = 0i32;
    let mut braced = false;
    let mut i = from;
    while i < code.len() {
        match code[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' => {
                depth += 1;
                braced = true;
            }
            b'}' => {
                depth -= 1;
                if braced && depth == 0 {
                    return i + 1;
                }
            }
            b';' if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    code.len()
}

/// Past the attribute whose `#` is at `at`: the byte after its `]`.
fn attribute_end(code: &[u8], at: usize) -> usize {
    let mut depth = 0;
    let mut i = at;
    while i < code.len() {
        match code[i] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    code.len()
}

/// The byte ranges of test-only items, the modules they declare, and
/// whether the whole file is test code.
fn test_regions(code: &[u8]) -> (Vec<(usize, usize)>, Vec<String>, bool) {
    let text = String::from_utf8_lossy(code);
    let mut regions = Vec::new();
    let mut children = Vec::new();
    let mut at = 0;
    while let Some(p) = text[at..].find("#[cfg(").map(|p| at + p) {
        let mut i = attribute_end(code, p);
        at = i;
        if !is_test_cfg(&text[p..i]) {
            continue;
        }
        // Past any further attributes, the item.
        loop {
            while i < code.len() && code[i].is_ascii_whitespace() {
                i += 1;
            }
            if code.get(i) == Some(&b'#') && code.get(i + 1) == Some(&b'[') {
                i = attribute_end(code, i);
            } else {
                break;
            }
        }
        let end = item_end(code, i);
        let item = text[i..end].trim();
        let words: Vec<&str> = item.split(|c: char| c.is_whitespace() || c == ';' || c == '{').filter(|w| !w.is_empty()).collect();
        let module = words.iter().position(|w| *w == "mod").and_then(|m| words.get(m + 1));
        if let Some(name) = module
            && item.trim_end().ends_with(';')
            && !item.contains('{')
        {
            children.push(name.to_string());
        }
        regions.push((p, end));
        at = end;
    }
    let all = text.contains("#![cfg(test)]");
    (regions, children, all)
}

/// Where field `name` (`name:`, a whole word) is inside `code[from..end]`.
fn field(code: &str, from: usize, end: usize, name: &str) -> Option<usize> {
    let mut at = from;
    while let Some(p) = code[at..end].find(name).map(|p| at + p) {
        let before = code.as_bytes().get(p.wrapping_sub(1)).copied().unwrap_or(b' ');
        let after = code[p + name.len()..end].trim_start();
        if !(before.is_ascii_alphanumeric() || before == b'_') && after.starts_with(':') && !after.starts_with("::") {
            return Some(p);
        }
        at = p + name.len();
    }
    None
}

fn is_test_cfg(attr: &str) -> bool {
    let words: Vec<&str> = attr.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    words.contains(&"test") && !attr.replace(' ', "").contains("not(test")
}

fn line_of(code: &[u8], at: usize) -> usize {
    code[..at.min(code.len())].iter().filter(|&&b| b == b'\n').count() + 1
}

/// A whole `VICTORY_*` name.
pub fn is_var(text: &str) -> bool {
    text.len() > "VICTORY_".len()
        && text.starts_with("VICTORY_")
        && text.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Reads one file.
pub fn scan(text: &str) -> Scanned {
    let (code, lits) = lex(text);
    let (regions, test_children, all_test) = test_regions(&code);
    let in_test = |at: usize| all_test || regions.iter().any(|&(a, b)| at >= a && at < b);
    let mut out = Scanned { test_children, all_test, ..Scanned::default() };
    let lit_after = |at: usize, n: usize| lits.iter().filter(|l| l.at >= at).nth(n);
    let code_text = String::from_utf8_lossy(&code).into_owned();

    for l in &lits {
        if is_var(&l.text) && !in_test(l.at) {
            out.reads.push((l.text.clone(), l.line));
        }
    }
    for table in ["[&Live;", "[&'static Live;", "[&perf::Live;", "[&crate::perf::Live;", "[Switch;"] {
        let mut from = 0;
        while let Some(p) = code_text[from..].find(table).map(|p| from + p) {
            from = p + table.len();
            if !in_test(p) {
                out.old_tables.push(line_of(&code, p));
            }
        }
    }

    // Live and Custom statics.
    for (kind, ty, opener) in [(Kind::Live, ": Live = ", "Live::new("), (Kind::Custom, ": Custom = ", "Custom {")] {
        let mut from = 0;
        while let Some(p) = code_text[from..].find(ty).map(|p| from + p) {
            from = p + ty.len();
            let line_start = code_text[..p].rfind('\n').map_or(0, |n| n + 1);
            let head = &code_text[line_start..p];
            let Some(ident) = head.split_whitespace().last() else { continue };
            if !head.split_whitespace().any(|w| w == "static") {
                continue;
            }
            if in_test(p) {
                continue;
            }
            let line = line_of(&code, p);
            let after = &code_text[from..];
            if !after.starts_with(opener) {
                out.errors.push(format!(
                    "line {line}: static {ident}: {} is not made with `{opener}` directly; the switch index cannot read it",
                    &ty[2..ty.len() - 3]
                ));
                continue;
            }
            let at_column_0 = head.starts_with("pub(crate) static ") || head.starts_with("pub static ") || head.starts_with("static ");
            if !at_column_0 {
                out.errors.push(format!(
                    "line {line}: static {ident} is not at column 0 at the top of its file: the switch index takes declarations only there"
                ));
                continue;
            }
            let (name, var) = match kind {
                Kind::Live => (lit_after(from, 0), lit_after(from, 1)),
                _ => {
                    let end = item_end(&code, from);
                    let value = |f: &str| field(&code_text, from, end, f).and_then(|q| lit_after(q, 0)).filter(|l| l.at < end);
                    (value("name"), value("var"))
                }
            };
            match (name, var) {
                (Some(n), Some(v)) => out.decls.push(Decl {
                    kind,
                    ident: ident.to_string(),
                    name: n.text.clone(),
                    var: v.text.clone(),
                    default: String::new(),
                    what: String::new(),
                    line,
                }),
                _ => out.errors.push(format!("line {line}: static {ident}: no name and variable as string literals")),
            }
        }
    }

    // Launch-only variables.
    let mut from = 0;
    while let Some(p) = code_text[from..].find("launch_var!(").map(|p| from + p) {
        from = p + "launch_var!(".len();
        if in_test(p) || code_text[..p].ends_with("macro_rules! ") {
            continue;
        }
        let line = line_of(&code, p);
        match (lit_after(from, 0), lit_after(from, 1), lit_after(from, 2)) {
            (Some(v), Some(d), Some(w)) if is_var(&v.text) => out.decls.push(Decl {
                kind: Kind::Launch,
                ident: String::new(),
                name: v.text.clone(),
                var: v.text.clone(),
                default: d.text.clone(),
                what: w.text.clone(),
                line,
            }),
            _ => out.errors.push(format!("line {line}: launch_var! takes \"VICTORY_NAME\", \"default\", \"what\"")),
        }
    }
    out
}

/// The module path of the file at `rel` (relative to its crate's `src`,
/// `/`-separated): `perf.rs` is `crate::perf`, `host/modmenu.rs`
/// `crate::host::modmenu`, `a/mod.rs` `crate::a`, `lib.rs` `crate`.
pub fn module_path(rel: &str) -> String {
    let rel = rel.trim_end_matches(".rs");
    let mut parts: Vec<&str> = rel.split('/').collect();
    if matches!(parts.last(), Some(&"mod") | Some(&"lib") | Some(&"main")) {
        parts.pop();
    }
    std::iter::once("crate").chain(parts).collect::<Vec<_>>().join("::")
}

/// Every `.rs` file under `dir`, as (path relative to `dir` with `/`,
/// full path), sorted.
pub fn rust_files(dir: &std::path::Path) -> Vec<(String, std::path::PathBuf)> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, std::path::PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                out.push((rel, path));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Every file of a crate's `src` read, test-only modules left out (those
/// declared under `#[cfg(test)]`, `tests.rs` and `*_tests.rs`).
pub fn scan_crate(src: &std::path::Path) -> Vec<(String, Scanned)> {
    let files = rust_files(src);
    let mut scanned: Vec<(String, Scanned)> = files
        .iter()
        .map(|(rel, path)| (rel.clone(), scan(&std::fs::read_to_string(path).unwrap_or_default())))
        .collect();
    // Test-only files: the children named under #[cfg(test)], and what is
    // below them.
    let mut test_dirs: BTreeSet<String> = BTreeSet::new();
    for (rel, s) in &scanned {
        let stem = rel.trim_end_matches(".rs");
        let dir = match stem.rsplit_once('/') {
            Some((d, last)) if matches!(last, "mod" | "lib" | "main") => d.to_string(),
            None if matches!(stem, "lib" | "main") => String::new(),
            _ => stem.to_string(),
        };
        for child in &s.test_children {
            let base = if dir.is_empty() { child.clone() } else { format!("{dir}/{child}") };
            test_dirs.insert(base);
        }
    }
    scanned.retain(|(rel, s)| {
        let stem = rel.trim_end_matches(".rs").trim_end_matches("/mod");
        let name = stem.rsplit('/').next().unwrap_or(stem);
        let test_file = s.all_test
            || name == "tests"
            || name.ends_with("_tests")
            || test_dirs.iter().any(|d| stem == d || stem.starts_with(&format!("{d}/")));
        !test_file
    });
    scanned
}
