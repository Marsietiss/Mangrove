//! Diagnostics for the failed `Deserialize*PipelineStateX` calls: which GPU
//! code the title hands them, and whether the same code reaches the normal
//! create path (so the title falls back) or not (it goes without).
#![cfg(feature = "diagnostics")]

use std::collections::HashSet;
use std::sync::Mutex;

#[derive(Default)]
struct State {
    calls: [u64; 2],
    /// Code hashes the deserialize calls carried.
    seen: HashSet<u64>,
    /// Code hashes of shaders created through the normal path.
    created: HashSet<u64>,
    /// Code hashes of shaders translated.
    translated: HashSet<u64>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(State::default))
}

fn hash(code: &[u8]) -> u64 {
    let h = blake3::hash(code);
    u64::from_le_bytes(h.as_bytes()[..8].try_into().unwrap_or_default())
}

/// Hashes of the GPU code of each program in a shader container.
fn codes(container: &[u8]) -> Vec<u64> {
    use victory_shader::{Container, FourCC};
    let Ok(c) = Container::parse(container) else {
        return Vec::new();
    };
    let Some(part) = c.part(FourCC::DXIL).or(c.part(FourCC::ACCC)) else {
        return Vec::new();
    };
    victory_shader::native_programs(part.data)
        .map(|p| p.iter().map(|p| hash(&p.code)).collect())
        .unwrap_or_default()
}

pub(crate) fn note_created(container: &[u8]) {
    let h = codes(container);
    with(|s| s.created.extend(h));
}

pub(crate) fn note_translated(container: &[u8]) {
    let h = codes(container);
    with(|s| s.translated.extend(h));
}

/// A failed deserialize call: `compute` is slot 0x218; `desc` the title's
/// description (root signature, packet, metadata, then the shader blocks of
/// `{code ptr, size, metadata ptr, size}`: one for compute, seven for graphics).
pub(crate) fn note_call(compute: bool, desc: *const u8) {
    #[cfg(windows)]
    {
        let blocks = if compute { 1 } else { 7 };
        let mut raw = vec![0u8; 8 * (5 + 4 * blocks)];
        let ok = !desc.is_null() && crate::host::read_into(desc, &mut raw);
        let mut found = Vec::new();
        if ok {
            let word = |i: usize| u64::from_le_bytes(raw[8 * i..8 * i + 8].try_into().unwrap_or_default());
            for b in 0..blocks {
                let (ptr, size) = (word(5 + 4 * b) as usize, word(6 + 4 * b) as usize);
                if ptr != 0 && size > 0 && size <= 1 << 24 {
                    let mut isa = vec![0u8; size];
                    if crate::host::read_into(ptr as *const u8, &mut isa) {
                        found.push(hash(&isa));
                    }
                }
            }
        }
        with(|s| {
            s.calls[usize::from(compute)] += 1;
            s.seen.extend(found);
        });
    }
    #[cfg(not(windows))]
    with(|s| s.calls[usize::from(compute)] += u64::from(!desc.is_null()));
}

/// The report line, with the 5 s frame pacing line.
pub(crate) fn report() {
    with(|s| {
        if s.calls == [0, 0] {
            return;
        }
        let created = s.seen.iter().filter(|h| s.created.contains(h)).count();
        let translated = s.seen.iter().filter(|h| s.translated.contains(h)).count();
        let mut never: Vec<_> = s.seen.iter().filter(|h| !s.translated.contains(h)).copied().collect();
        never.sort_unstable();
        let samples: Vec<String> = never.iter().take(8).map(|h| format!("{h:016x}")).collect();
        tracing::info!(
            graphics_calls = s.calls[0],
            compute_calls = s.calls[1],
            distinct_isa = s.seen.len(),
            in_created = created,
            in_translated = translated,
            never_translated = ?samples,
            "deserialize overlap"
        );
    });
}
