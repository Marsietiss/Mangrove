//! LARP-CACHE-KEY-2: what of a source file can change what it makes, for the keys that
//! follow from code (`crate::translator_digest`, `larp-gpu`'s shader cache and its build
//! script's digest of the code a pipeline's description follows from). No dependencies:
//! `larp-gpu/build.rs` compiles this file too.

/// What of a source can change what it makes: the text without carriage returns and
/// without the modules only tests compile, written inline (a line `#[cfg(test)]` or
/// `#[cfg(all(test, ...))]`, the next line `mod <name> {`, through the first line that
/// is `}` alone: rustfmt's close of a top-level module, never later than the module's
/// own close). Anything else stays: an attribute between the two lines, a module of
/// another form, code at the top level after it.
pub fn key_text(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < lines.len() {
        let attr = lines[i].trim_end();
        let test_only = attr == "#[cfg(test)]" || (attr.starts_with("#[cfg(all(test,") && attr.ends_with(")]"));
        let opens = lines.get(i + 1).is_some_and(|l| {
            let l = l.trim_end();
            (l.starts_with("mod ") || l.starts_with("pub mod ") || l.starts_with("pub(crate) mod ")) && l.ends_with('{')
        });
        if test_only && opens {
            if let Some(close) = (i + 2..lines.len()).find(|&j| lines[j].trim_end() == "}") {
                i = close + 1;
                continue;
            }
        }
        out.push_str(&lines[i].replace('\r', ""));
        if i + 1 < lines.len() {
            out.push('\n');
        }
        i += 1;
    }
    out
}
