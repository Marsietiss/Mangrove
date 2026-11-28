//! The water's transmission tile allocator (`water_shading:CS_TransmissionVolumetrics_GenerateTiles`,
//! log hash 1aa247ed3653b616) on 32-lane hosts: each admitted lane appends its own tile.
//!
//! Port of trustno1-coder/VIctory-NVIDIA PR #45 (69e7e009, xss3009, GPL-3.0): the console
//! program reserves its slots with one wave-wide `buffer_atomic_add` of the lane count by the
//! first lane, then hands each lane `first + mbcnt`. Its 32-lane forms build lists with missing
//! and duplicate tiles (the sea's dark/grey rectangles); the paired form needs
//! `VICTORY_WAVE_PAIRS_FP32`, which this avoids. The rewrite keeps the classification masks,
//! counters, addresses, waits and the index reversal, and makes every lane add 1 for itself.
//! Only for this one program (container digest and code fingerprint checked; anything else is
//! left as it is). `VICTORY_WATER_TILE_APPEND=0` turns it off.

use std::ops::Range;

use crate::native::{HwStage, NativeProgram};

pub(super) const CONTAINER_ID: [u8; 16] = [
    0xf5, 0xd1, 0x0c, 0xde, 0x74, 0x33, 0x37, 0x82, 0xf3, 0x0f, 0x9b, 0xb5, 0x56, 0xc0, 0x73, 0xd4,
];
const PROGRAM_ID: u64 = 0x377a_8d97_4fb8_631f;
const PROGRAM_BYTES: usize = 2112;

pub(super) fn on() -> bool {
    std::env::var_os("VICTORY_WATER_TILE_APPEND").is_none_or(|v| v != "0")
}

/// Rewrites the allocator in place; false (nothing changed) for any other program.
pub(super) fn rewrite(native: &mut NativeProgram) -> bool {
    if native.stage != HwStage::Cs || !native.wave64 || native.code.len() != PROGRAM_BYTES {
        return false;
    }
    let code = &mut native.code;
    let fingerprint = code.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    if fingerprint != PROGRAM_ID {
        return false;
    }
    // `v_mov_b32 v5, 0` at 0x6c4: inline constant 0 (128) with its low bit set is 1 (129).
    let mut unit_move: [u8; 4] = code[0x6c4..0x6c8].try_into().unwrap();
    unit_move[0] |= 1;
    let nop: [u8; 4] = code[0x6d8..0x6dc].try_into().unwrap(); // s_nop 0
    // front list: v5 = 1; buffer_atomic_add v5 (returned); s_waitcnt vmcnt(0)
    inline_append(code, 0x6a8..0x704, unit_move, nop, &[0x6dc..0x6e4, 0x6f0..0x6f4]);
    // back list: the same at offset 32, then its load, waits and the index reversal
    inline_append(
        code,
        0x70c..0x774,
        unit_move,
        nop,
        &[0x740..0x748, 0x74c..0x754, 0x75c..0x760, 0x770..0x774],
    );
    true
}

/// `body` becomes `unit_move`, the `kept` instructions in order, then `nop`s.
fn inline_append(code: &mut [u8], body: Range<usize>, unit_move: [u8; 4], nop: [u8; 4], kept: &[Range<usize>]) {
    let mut append = Vec::with_capacity(body.len());
    append.extend_from_slice(&unit_move);
    for range in kept {
        append.extend_from_slice(&code[range.clone()]);
    }
    let written = append.len();
    let body = &mut code[body];
    body[..written].copy_from_slice(&append);
    for slot in body[written..].chunks_exact_mut(4) {
        slot.copy_from_slice(&nop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{ComputeIo, StageIo};

    fn program(code: Vec<u8>) -> NativeProgram {
        NativeProgram {
            stage: HwStage::Cs,
            wave64: true,
            vgprs: 20,
            layout: Vec::new(),
            used: Vec::new(),
            io: StageIo::Cs(ComputeIo { rsrc2: 0, threads: [8, 8, 1] }),
            code,
        }
    }

    #[test]
    fn other_programs_are_left_alone() {
        for code in [vec![0u8; PROGRAM_BYTES], vec![0u8; 64]] {
            let mut p = program(code.clone());
            assert!(!rewrite(&mut p));
            assert_eq!(p.code, code);
        }
        let mut p = program(vec![0u8; PROGRAM_BYTES]);
        p.wave64 = false;
        assert!(!rewrite(&mut p));
    }

    #[test]
    fn the_append_keeps_its_instructions_in_order() {
        let mut code: Vec<u8> = (0..0x780u32).flat_map(|w| w.to_le_bytes()).take(0x780).collect();
        code[0x6c4..0x6c8].copy_from_slice(&0x7E0A_0280u32.to_le_bytes()); // v_mov_b32 v5, 0
        code[0x6d8..0x6dc].copy_from_slice(&0xBF80_0000u32.to_le_bytes()); // s_nop 0
        let before = code.clone();
        let (one, nop) = (0x7E0A_0281u32.to_le_bytes(), 0xBF80_0000u32.to_le_bytes());
        inline_append(&mut code, 0x6a8..0x704, one, nop, &[0x6dc..0x6e4, 0x6f0..0x6f4]);
        assert_eq!(code[0x6a8..0x6ac], one);
        assert_eq!(code[0x6ac..0x6b4], before[0x6dc..0x6e4]);
        assert_eq!(code[0x6b4..0x6b8], before[0x6f0..0x6f4]);
        assert!(code[0x6b8..0x704].chunks(4).all(|w| w == nop));
        assert_eq!(code[..0x6a8], before[..0x6a8]);
        assert_eq!(code[0x704..], before[0x704..]);
    }
}
