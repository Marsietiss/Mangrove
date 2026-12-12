//! `LARP_MESH_DECL_BOUNDS` (DC-ARCH-1): the declared mesh maxima lowered to a
//! PROVEN per-program bound on the counts the console's allocation request sends.
//!
//! The per-group output allocation a D3D12 driver reserves is sized from the
//! DECLARED maxima (PSV0), not the runtime `SetMeshOutputCounts` values
//! (LARP-RQ-CARD-1 C4, LARP-SHADER-2 B2: achieved occupancy 6-9% after
//! MESH_LOOP cut registers; LARP_MESH_REAL_COUNTS measured neutral because it
//! changed the counts, not the allocation). The console's request packs the
//! vertex count in M0 bits 0-11 and the primitive count in bits 12-23
//! (LARP-MESH-COUNTS-1 `counts_asked`). Where the expression that builds M0
//! provably cannot exceed a bound below the declaration, declaring that bound
//! shrinks the allocation and keeps every observable output: the program's own
//! guards never export past its count, and the prologue's pre-cull covers the
//! whole declared range.
//!
//! The analysis is a static range propagation over the SSA values feeding M0:
//! each value gets a numeric upper bound AND a possible-bits mask (the packed
//! counts need the mask: an OR of two masked fields has a coarse numeric bound
//! but exact low bits). Every rule is an over-approximation; anything not
//! understood is `UNKNOWN`, and a program whose counts are not proven below its
//! declaration keeps it (counted, never silent). The structural admission is
//! the one LARP-MESH-COUNTS-1 verified on the device (18 of 19 jobs identical
//! outputs): one request, its entry block dominates every export, no loop
//! through it, no export before it.
//!
//! Off (`LARP_MESH_DECL_BOUNDS` unset or `0`): nothing here runs and the
//! translation is byte-identical (the call site in `lower.rs` tests the form
//! first). The planted form (tests only) declares the minimum (1/1): too low
//! for any group drawing more than one primitive, which the device check must
//! catch as clipped primitives.

use std::collections::{HashMap, HashSet};

use crate::gfx10::{Fields, Operand};
use crate::ir::{self, Exit, Inst, Program, Reg, Value, M0};

/// SOPP `s_sendmsg` message id: the console's allocation request (GS_ALLOC_REQ).
pub(crate) const GS_ALLOC_REQ: u16 = 9;

/// The vertex/primitive count fields of the request's M0 (LARP-MESH-COUNTS-1).
pub(crate) const COUNT_MASK: u32 = 0xFFF;
pub(crate) const PRIM_SHIFT: u32 = 12;

/// What is known of a value: its numeric upper bound `b`, its possible-bits
/// mask `p` (no bit outside it is ever set), and the upper bounds of its two
/// count fields, `l` (bits 0-11) and `h` (bits 12-23). The fields are tracked
/// apart because an OR of two packed fields has a coarse whole-value bound
/// while each field stays exact.
#[derive(Clone, Copy)]
struct Range {
    b: u32,
    p: u32,
    l: u32,
    h: u32,
    /// The value is provably exactly this (a literal, or an operation on exact
    /// values): shift amounts and bit-field widths read it.
    k: Option<u32>,
}

/// A value nothing is known about: every bit possible, every number up to it.
const UNKNOWN: Range = Range { b: u32::MAX, p: u32::MAX, l: COUNT_MASK, h: COUNT_MASK, k: None };

impl Range {
    const fn exact(k: u32) -> Self {
        Range { b: k, p: k, l: k & COUNT_MASK, h: (k >> PRIM_SHIFT) & COUNT_MASK, k: Some(k) }
    }
    const fn zero() -> Self {
        Self::exact(0)
    }
}

/// The proven declaration: maxima a mesh program's counts cannot exceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bound {
    pub vertices: u32,
    pub primitives: u32,
}

/// Where a value is made.
enum Def {
    /// Block, instruction index.
    Inst(usize, usize),
    /// Block, phi index.
    Phi(usize, usize),
    /// An entry value (user data, system values): nothing known.
    Input,
}

/// The static bound on the counts of `p`'s allocation request, lowered against
/// the declared maxima. `Err`: the declaration stays (the reason is counted).
/// `planted` (tests only): declare the minimum (1/1) — too low on purpose.
pub(crate) fn prove(p: &Program, max_v: u32, max_p: u32, planted: bool) -> Result<Bound, &'static str> {
    // One request, and the block it is entered from dominates every export
    // (LARP-MESH-COUNTS-1 plan_real_counts, the device-verified conditions).
    let sites: Vec<(usize, usize)> = (0..p.blocks.len())
        .flat_map(|b| (0..p.blocks[b].insts.len()).map(move |i| (b, i)))
        .filter(|&(b, i)| {
            let inst = &p.blocks[b].insts[i];
            inst.name() == "s_sendmsg" && matches!(inst.fields, Fields::Sopp { imm } if imm & 0xF == GS_ALLOC_REQ)
        })
        .collect();
    let &[(sb, si)] = &sites[..] else {
        return Err(if sites.is_empty() { "no allocation request" } else { "several allocation requests" });
    };
    let order = ir::reverse_postorder(&p.blocks);
    let mut index = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        index[b] = n;
    }
    let idom = ir::idoms(&p.blocks, &order, &index);
    let dominates = |a: usize, mut b: usize| loop {
        if a == b {
            return true;
        }
        if idom[b] == b || idom[b] == usize::MAX {
            return false;
        }
        b = idom[b];
    };
    let ways_in: Vec<usize> = p.blocks[sb].preds.iter().copied().filter(|&q| index[q] != usize::MAX).collect();
    let &[at] = &ways_in[..] else {
        return Err("a request's block with several ways in, or none");
    };
    if at == sb {
        return Err("a request's block that loops to itself");
    }
    for &b in &order {
        match p.blocks[b].exit {
            Exit::End if !dominates(at, b) => return Err("a way to an end that does not pass the counts block"),
            Exit::Indirect => return Err("an indirect jump"),
            _ => {}
        }
    }
    let mut stack: Vec<usize> = p.blocks[at].exit.successors().into_iter().collect();
    let mut been = vec![false; p.blocks.len()];
    while let Some(b) = stack.pop() {
        if b == at {
            return Err("the counts block in a loop");
        }
        if std::mem::replace(&mut been[b], true) {
            continue;
        }
        stack.extend(p.blocks[b].exit.successors());
    }
    for &b in &order {
        for (i, inst) in p.blocks[b].insts.iter().enumerate() {
            if !matches!(inst.fields, Fields::Exp { .. }) {
                continue;
            }
            if b == at {
                return Err("an export in the counts block");
            }
            if !dominates(at, b) {
                return Err("an export the counts block does not dominate");
            }
            if b == sb && i < si {
                return Err("an export before the request");
            }
        }
    }
    let m0 = p.blocks[sb].insts[si].read(Reg::S(M0)).ok_or("a request that reads no M0")?;

    // Every value's maker.
    let mut defs: HashMap<Value, Def> = HashMap::new();
    for &(_, v) in &p.inputs {
        defs.insert(v, Def::Input);
    }
    for (b, blk) in p.blocks.iter().enumerate() {
        for (k, ph) in blk.phis.iter().enumerate() {
            defs.insert(ph.value, Def::Phi(b, k));
        }
        for (i, inst) in blk.insts.iter().enumerate() {
            for &(_, v) in &inst.writes {
                defs.insert(v, Def::Inst(b, i));
            }
        }
    }

    let mut memo: HashMap<Value, Range> = HashMap::new();
    let mut visiting: HashSet<Value> = HashSet::new();
    let r = bound_value(m0, p, &defs, &mut memo, &mut visiting);
    // v = M0 & 0xFFF, p = (M0 >> 12) & 0xFFF: each field's own bound, capped
    // by the whole value's numeric bound and possible bits.
    let v = r.l.min(r.b).min(r.p & COUNT_MASK).max(1);
    let pr = r.h.min(r.b >> PRIM_SHIFT).min((r.p >> PRIM_SHIFT) & COUNT_MASK).max(1);
    let nv = max_v.min(v);
    let np = max_p.min(pr);
    if nv == max_v && np == max_p {
        return Err("no proven bound below the declaration");
    }
    // The planted form (tests only) declares the minimum: too low for any group
    // that draws more than one primitive, which the device check must catch.
    let (nv, np) = if planted { (1, 1) } else { (nv, np) };
    Ok(Bound { vertices: nv.max(1), primitives: np.max(1) })
}

/// The range of `v`: every rule over-approximates.
fn bound_value(
    v: Value,
    p: &Program,
    defs: &HashMap<Value, Def>,
    memo: &mut HashMap<Value, Range>,
    visiting: &mut HashSet<Value>,
) -> Range {
    if let Some(&r) = memo.get(&v) {
        return r;
    }
    // A cycle (a loop's phi) or a chain past the cap: nothing known.
    if visiting.len() > 2048 || !visiting.insert(v) {
        return UNKNOWN;
    }
    let r = match defs.get(&v) {
        None | Some(Def::Input) => UNKNOWN,
        Some(&Def::Phi(b, k)) => {
            let ph = &p.blocks[b].phis[k];
            let mut r = Range::zero();
            let mut first = true;
            let mut k0 = None;
            let mut same = true;
            for &a in &ph.args {
                let x = bound_value(a, p, defs, memo, visiting);
                if first {
                    k0 = x.k;
                    first = false;
                } else {
                    same &= x.k == k0;
                }
                r = Range { b: r.b.max(x.b), p: r.p | x.p, l: r.l.max(x.l), h: r.h.max(x.h), k: r.k };
            }
            Range { k: if same { k0 } else { None }, ..r }
        }
        Some(&Def::Inst(b, i)) => bound_inst(&p.blocks[b].insts[i], p, defs, memo, visiting),
    };
    visiting.remove(&v);
    memo.insert(v, r);
    r
}

/// The operand's range as this instruction reads it.
fn op_bound(
    inst: &Inst,
    op: &Operand,
    p: &Program,
    defs: &HashMap<Value, Def>,
    memo: &mut HashMap<Value, Range>,
    visiting: &mut HashSet<Value>,
) -> Range {
    let val = |v: Value| bound_value(v, p, defs, memo, visiting);
    match op {
        Operand::Const(c) => match crate::resource::inline(*c) {
            Some(k) => Range::exact(k),
            None => UNKNOWN, // a special source (vccz, execz, scc, lds_direct)
        },
        Operand::Scalar { code, .. } => {
            if *code == crate::gfx10::NULL {
                Range::zero()
            } else {
                inst.read(Reg::S(*code)).map(val).unwrap_or(UNKNOWN)
            }
        }
        Operand::Vector { reg, .. } => inst.read(Reg::V(*reg)).map(val).unwrap_or(UNKNOWN),
        Operand::Literal(k) => Range::exact(*k),
        _ => UNKNOWN,
    }
}

fn sat_add(a: u32, b: u32) -> u32 {
    a.saturating_add(b)
}

/// All bits at or below the highest possible bit (a shift by an unknown amount).
fn smears(mask: u32) -> u32 {
    if mask == 0 { 0 } else { u32::MAX >> mask.leading_zeros() }
}

fn bound_inst(
    inst: &Inst,
    p: &Program,
    defs: &HashMap<Value, Def>,
    memo: &mut HashMap<Value, Range>,
    visiting: &mut HashSet<Value>,
) -> Range {
    let name = inst.name();
    // Scalar (Sop) and vector (Valu) arithmetic both feed the counts (the
    // console computes them per lane, then readfirstlane). A load, an export, a
    // message or anything else: the value is not a number this analysis follows.
    let (src, imm): (&[Operand], Option<u16>) = match &inst.fields {
        Fields::Sop { src, imm, .. } => (src, *imm),
        Fields::Valu(v) => {
            // Sub-dword selects, negation/abs, clamping, output modifiers and
            // 16-bit opsel change the value beyond these rules: nothing known.
            // DPP/swizzle only move whole values between lanes (each lane's
            // range is preserved), so they stay safe.
            if v.sdwa.is_some() || v.neg != 0 || v.abs != 0 || v.neg_hi != 0 || v.clamp || v.omod != 0 || v.opsel != 0 || v.opsel_hi != 0 {
                return UNKNOWN;
            }
            (&v.src, None)
        }
        _ => return UNKNOWN,
    };
    let mut ob = |k: usize| src.get(k).map(|op| op_bound(inst, op, p, defs, memo, visiting)).unwrap_or(UNKNOWN);
    let x = ob(0);
    let y = ob(1);
    let sext = || i32::from(imm.unwrap_or(0) as i16) as u32;
    let cap = |v: u32| v.min(COUNT_MASK);
    let both = |f: fn(u32, u32) -> u32| match (x.k, y.k) {
        (Some(a), Some(b)) => Some(f(a, b)),
        _ => None,
    };
    match name {
        "s_mov_b32" | "v_mov_b32" | "v_readfirstlane_b32" | "v_mov_b32_e32" => x,
        "s_movk_i32" => Range::exact(sext()),
        "s_getpc_b64" => Range::exact(inst.machine.offset as u32 + 4),
        "s_and_b32" | "v_and_b32" => Range { b: x.b.min(y.b), p: x.p & y.p, l: x.l.min(y.l), h: x.h.min(y.h), k: both(|a, b| a & b) },
        "s_andn2_b32" | "v_andn2_b32" => Range { k: both(|a, b| a & !b), ..x }, // x & ~y: bits a subset of x's
        "s_or_b32" | "v_or_b32" => Range {
            b: sat_add(x.b, y.b),
            p: x.p | y.p,
            l: cap(sat_add(x.l, y.l)),
            h: cap(sat_add(x.h, y.h)),
            k: both(|a, b| a | b),
        },
        "s_xor_b32" | "v_xor_b32" => Range {
            b: sat_add(x.b, y.b),
            p: x.p | y.p,
            l: cap(sat_add(x.l, y.l)),
            h: cap(sat_add(x.h, y.h)),
            k: both(|a, b| a ^ b),
        },
        "s_lshr_b32" | "s_ashr_i32" | "v_lshr_b32" | "v_ashr_i32" => {
            if (name == "s_ashr_i32" || name == "v_ashr_i32") && x.b >= 0x8000_0000 {
                return UNKNOWN; // a negative value stays negative: as u32, near MAX
            }
            match y.k {
                Some(0) => x,
                Some(k) if k < 32 => {
                    // bits k..k+11 come from the low field and (k<12) the high.
                    let l = cap(sat_add(x.l >> k, if k < 12 { x.h << (12 - k) } else { 0 }));
                    // bits 12+k..23+k: the high field shifted, plus the tail
                    // (bits 24+) when any is possible.
                    let h = if x.p >> 24 != 0 { COUNT_MASK } else { cap(x.h >> k) };
                    Range { b: x.b >> k, p: x.p >> k, l, h, k: x.k.map(|a| a >> k) }
                }
                Some(_) => Range::zero(),
                None => Range { b: x.b, p: smears(x.p), l: COUNT_MASK, h: COUNT_MASK, k: None },
            }
        }
        "s_lshl_b32" | "v_lshl_b32" => match y.k {
            Some(0) => x,
            Some(k) if k < 32 => {
                let l = if k >= 12 { 0 } else { cap(x.l << k) };
                let h = cap(if k < 12 { sat_add(x.l >> (12 - k), x.h << k) } else { x.l << (k - 12) });
                Range { b: x.b.saturating_mul(1u32 << k), p: x.p << k, l, h, k: x.k.map(|a| a.wrapping_shl(k)) }
            }
            Some(_) => Range::zero(),
            None => UNKNOWN,
        },
        "s_min_u32" | "v_min_u32" => Range { b: x.b.min(y.b), p: x.p | y.p, l: x.l.min(y.l), h: x.h.min(y.h), k: both(|a, b| a.min(b)) },
        "s_max_u32" | "v_max_u32" => Range { b: x.b.max(y.b), p: x.p | y.p, l: x.l.max(y.l), h: x.h.max(y.h), k: both(|a, b| a.max(b)) },
        "s_min_i32" | "s_max_i32" | "v_min_i32" | "v_max_i32" => {
            if x.b >= 0x8000_0000 || y.b >= 0x8000_0000 {
                UNKNOWN
            } else if name == "s_min_i32" || name == "v_min_i32" {
                Range { b: x.b.min(y.b), p: x.p | y.p, l: x.l.min(y.l), h: x.h.min(y.h), k: both(|a, b| a.min(b)) }
            } else {
                Range { b: x.b.max(y.b), p: x.p | y.p, l: x.l.max(y.l), h: x.h.max(y.h), k: both(|a, b| a.max(b)) }
            }
        }
        "s_cselect_b32" | "v_cndmask_b32" => Range {
            b: x.b.max(y.b),
            p: x.p | y.p,
            l: x.l.max(y.l),
            h: x.h.max(y.h),
            k: match (x.k, y.k) { (Some(a), Some(b)) if a == b => Some(a), _ => None },
        },
        "s_add_u32" | "s_add_i32" | "v_add_u32" | "v_add_i32" => {
            if y.p == 0 {
                x
            } else if x.p == 0 {
                y
            } else {
                // the low field can wrap (only smaller); a carry reaches bit 12.
                Range { b: sat_add(x.b, y.b), p: u32::MAX, l: cap(sat_add(x.l, y.l)), h: cap(sat_add(x.h, y.h) + 1), k: both(|a, b| a.wrapping_add(b)) }
            }
        }
        "s_addk_i32" => {
            let k = sext();
            if k as i32 >= 0 {
                Range { b: sat_add(x.b, k), p: u32::MAX, l: cap(sat_add(x.l, k & COUNT_MASK)), h: cap(sat_add(x.h, k >> PRIM_SHIFT) + 1), k: x.k.map(|a| a.wrapping_add(k)) }
            } else {
                UNKNOWN // a negative add can wrap
            }
        }
        "s_sub_u32" | "s_sub_i32" | "v_sub_u32" | "v_sub_i32" => {
            if y.p == 0 { x } else { Range { k: both(|a, b| a.wrapping_sub(b)), ..UNKNOWN } } // a borrow wraps the bounds
        }
        "s_mul_u32" | "s_mul_i32" | "v_mul_u32" | "v_mul_i32" => {
            if x.p == 0 || y.p == 0 {
                Range::zero()
            } else if y.k == Some(1) {
                x
            } else if x.k == Some(1) {
                y
            } else {
                Range { b: x.b.saturating_mul(y.b), p: u32::MAX, l: COUNT_MASK, h: COUNT_MASK, k: both(|a, b| a.wrapping_mul(b)) }
            }
        }
        "s_mulk_i32" => {
            let k = sext();
            if k == 1 {
                x
            } else if k as i32 >= 0 {
                Range { b: x.b.saturating_mul(k), p: u32::MAX, l: COUNT_MASK, h: COUNT_MASK, k: x.k.map(|a| a.wrapping_mul(k)) }
            } else {
                UNKNOWN
            }
        }
        "s_bfe_u32" | "v_bfe_u32" => match y.k {
            Some(k) => {
                // src1: offset in bits 0-4, width in bits 16-22 (the same decode
                // the device-verified translation uses, lower.rs `s_bfe_u32`).
                // Reading width from bits 8-12 gave width 0 for e.g. 0x00070007
                // (width 7, offset 7), collapsing the count to 1 and clipping
                // real primitives -- the device differential caught it.
                let width = (k >> 16) & 0x7F;
                let offset = k & 0x1F;
                let mask = if width >= 32 { u32::MAX } else { (1u32 << width) - 1 };
                let b = (x.b >> offset).min(mask);
                Range { b, p: mask, l: cap(b), h: if width <= 12 { 0 } else { cap(b >> PRIM_SHIFT) }, k: x.k.map(|a| (a >> offset) & mask) }
            }
            None => UNKNOWN,
        },
        // Negations, 64-bit forms, comparisons' SCC, register moves the emitter
        // does not model: nothing known.
        _ => UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use crate::dxbc::Container;
    use crate::native::{HwStage, MeshIo, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    use super::super::xcost::{DECL_BOUNDS_OFF, DECL_BOUNDS_ON, DECL_BOUNDS_PLANTED, DeclBoundsOverride};

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    const S_ENDPGM: u32 = 0xBF81_0000;
    const S_SENDMSG_ALLOC: u32 = 0xBF90_0009;
    /// SOP1 `s_mov_b32 m0, <literal>` (the literal follows).
    const S_MOV_M0_LITERAL: u32 = 0xBE80_0000 | 124 << 16 | 0x03 << 8 | 255;
    /// SOPC `s_cmp_eq_u32 0, 1` (a branch both ways of which stay in the program).
    const S_CMP_S0_0: u32 = 0xBF00_0000 | 6 << 16 | 129 << 8 | 128;
    const fn s_cbranch_scc0(n: u16) -> u32 {
        0xBF84_0000 | n as u32
    }
    /// SOP2: op in [29:23], dst in [22:16], src1 in [15:8], src0 in [7:0].
    const fn sop2(op: u32, dst: u32, src1: u32, src0: u32) -> u32 {
        0x8000_0000 | op << 23 | dst << 16 | src1 << 8 | src0
    }
    /// SOPK `s_movk_i32 dst, imm16`.
    const fn sopk_movk(dst: u32, imm: u16) -> u32 {
        0xB000_0000 | dst << 16 | imm as u32
    }
    const S_AND: u32 = 0x0E;
    const S_OR: u32 = 0x10;
    const S_LSHL: u32 = 0x1E;
    const S_LSHR: u32 = 0x20;
    const S_MIN_U32: u32 = 0x07;
    const S_ADD: u32 = 0x00;
    const S_CSELECT: u32 = 0x0A;
    const S_BFE_U32: u32 = 0x27;
    /// Inline constant operand code for a small non-negative integer.
    const fn inline(k: u32) -> u32 {
        128 + k
    }
    const M0: u32 = 124;

    /// A console mesh program of `threads` lanes running `body` (no export),
    /// declared 128 vertices and 128 primitives.
    fn mesh_native(body: &[u32], threads: u32) -> NativeProgram {
        let mut words = body.to_vec();
        words.push(S_ENDPGM);
        NativeProgram {
            stage: HwStage::Ms,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 0, slot: 0 }],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 0,
                slot: 0,
            }],
            io: StageIo::Ms(MeshIo { outputs: Vec::new(), clip_cntl: 0, threads, max_vertices: 128, max_primitives: 128, topology: 2, lds_bytes: 0 }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    /// `native` translated with `LARP_MESH_DECL_BOUNDS` as `form`, and the form
    /// the lowering took.
    fn translated(native: &NativeProgram, form: Option<u8>) -> (Vec<u8>, Option<Result<(), &'static str>>) {
        let _o = form.map(DeclBoundsOverride::set);
        let _ = super::super::xcost::decl_bounds_counts();
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let st = structure::structure(&p).expect("structure");
        let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
        let io = io::raise(&p, native).expect("io::raise");
        let c = Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
        let dxil = super::super::emit(&c, native, &p, &st, &io, &res).expect("emit").dxil;
        (dxil, super::super::xcost::LAST_DECL.get())
    }

    fn validated(name: &str, dxil: &[u8]) {
        let Ok(mut v) = super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref()) else {
            panic!("no DXIL validator: {name} is not checked");
        };
        let mut copy = dxil.to_vec();
        v.validate(&mut copy).unwrap_or_else(|e| panic!("{name}: {e}"));
    }

    /// The request behind a branch one lane takes, its M0 a literal count: the
    /// declaration comes down to it, off is byte-identical, the module passes
    /// the validator, and the planted form is strictly lower (too low).
    #[test]
    fn constant_counts_lower_the_declaration() {
        // M0 = 24 vertices | 10 primitives << 12, asked behind a branch.
        let body = [S_MOV_M0_LITERAL, 24 | 10 << 12, S_CMP_S0_0, s_cbranch_scc0(1), S_SENDMSG_ALLOC];
        let native = mesh_native(&body, 128);
        let (plain, none) = translated(&native, None);
        let (off, off_form) = translated(&native, Some(DECL_BOUNDS_OFF));
        assert_eq!(plain, off, "LARP_MESH_DECL_BOUNDS=0 changed the translation");
        assert_eq!((none, off_form), (None, None), "the bounds ran with the switch off");
        let (on, form) = translated(&native, Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Ok(())), "the proven bound was not taken");
        assert_ne!(on, off, "the lowered declaration left the module as it was");
        validated("constant counts", &on);
        let (planted, pform) = translated(&native, Some(DECL_BOUNDS_PLANTED));
        assert_eq!(pform, Some(Ok(())));
        assert_ne!(planted, on, "the planted bound is not lower than the proven one");
        validated("planted", &planted);
    }

    /// The packed counts from two masked entry fields: the possible-bits mask
    /// bounds each field even though the OR's numeric bound is coarse.
    #[test]
    fn masked_fields_bound_each_count() {
        // s2 = s0 & 63; s3 = s1 & 63; s3 <<= 12; m0 = s2 | s3.
        let body = [
            sop2(S_AND, 2, inline(63), 0),
            sop2(S_AND, 3, inline(63), 1),
            sop2(S_LSHL, 3, inline(12), 3),
            sop2(S_OR, M0, 3, 2),
            S_CMP_S0_0,
            s_cbranch_scc0(1),
            S_SENDMSG_ALLOC,
        ];
        let native = mesh_native(&body, 128);
        let (on, form) = translated(&native, Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Ok(())), "masked fields were not bounded");
        validated("masked fields", &on);
        // The declaration is 63/63: read it back out of the PSV0 bytes.
        let (off, _) = translated(&native, Some(DECL_BOUNDS_OFF));
        assert_ne!(on, off);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir");
        let b = super::prove(&p, 128, 128, false).expect("prove");
        assert_eq!((b.vertices, b.primitives), (63, 63), "the packed fields' bounds");
    }

    /// An unmasked entry value (a header load's stand-in): nothing proven, the
    /// declaration stays, and the module is the same bytes as off.
    #[test]
    fn unmasked_counts_keep_the_declaration() {
        let body = [sop2(S_ADD, M0, inline(0), 0), S_CMP_S0_0, s_cbranch_scc0(1), S_SENDMSG_ALLOC];
        let native = mesh_native(&body, 128);
        let (off, _) = translated(&native, Some(DECL_BOUNDS_OFF));
        let (on, form) = translated(&native, Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Err("no proven bound below the declaration")));
        assert_eq!(on, off, "a kept program was changed");
    }

    /// min, cselect and a join: the bound is the larger arm; a shift of a
    /// masked field divides the bound.
    #[test]
    fn min_select_join_and_shift_bounds() {
        // m0 = min(s0, 64) | (cselect(s1 & 31, 7, scc) << 12)
        let body = [
            sop2(S_MIN_U32, 2, inline(64), 0),
            sop2(S_AND, 3, inline(31), 1),
            sop2(S_CSELECT, 3, inline(7), 3),
            sop2(S_LSHL, 3, inline(12), 3),
            sop2(S_OR, M0, 3, 2),
            S_CMP_S0_0,
            s_cbranch_scc0(1),
            S_SENDMSG_ALLOC,
        ];
        let p = ir::build(&mesh_native(&body, 128).code, false, 8).expect("ir");
        let b = super::prove(&p, 128, 128, false).expect("prove");
        assert_eq!((b.vertices, b.primitives), (64, 31));
        // bfe of the vertex field to 6 bits (width 6 in bits 16-22, offset 0 =
        // 6<<16 in a register): 63.
        let body2 = [
            0xBE80_0000 | 2 << 16 | 0x03 << 8 | 255,
            6 << 16,
            sop2(S_BFE_U32, 3, 2, 0),
            sop2(S_OR, M0, inline(0), 3),
            S_CMP_S0_0,
            s_cbranch_scc0(1),
            S_SENDMSG_ALLOC,
        ];
        let p2 = ir::build(&mesh_native(&body2, 128).code, false, 8).expect("ir");
        let b2 = super::prove(&p2, 128, 128, false).expect("prove");
        assert_eq!(b2.vertices, 63);
    }

    /// Must fail (the refusals): two requests, none, an export the counts block
    /// does not dominate — each keeps the declaration with its reason, and the
    /// module is then the same bytes as off.
    #[test]
    fn refused_where_the_counts_are_not_the_groups() {
        let twice = [S_MOV_M0_LITERAL, 3 | 1 << 12, S_SENDMSG_ALLOC, S_SENDMSG_ALLOC];
        let (_, form) = translated(&mesh_native(&twice, 128), Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Err("several allocation requests")));
        let (_, form) = translated(&mesh_native(&[], 128), Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Err("no allocation request")));
        // The request in the entry itself: several ways in (none) — refused.
        let straight = [S_MOV_M0_LITERAL, 3 | 1 << 12, S_SENDMSG_ALLOC];
        let (off, _) = translated(&mesh_native(&straight, 128), Some(DECL_BOUNDS_OFF));
        let (on, form) = translated(&mesh_native(&straight, 128), Some(DECL_BOUNDS_ON));
        assert_eq!(form, Some(Err("a request's block with several ways in, or none")));
        assert_eq!(on, off, "a refused program was changed");
    }

    /// Over a title's pipeline book (`LARP_CACHE_KEY_BOOK`, a `created-shaders.bin`):
    /// each mesh program translated with no switch, off, and on; lowered + kept =
    /// mesh programs (unaccounted 0), off the same bytes as no switch for every
    /// one, every lowered translation accepted by the DXIL validator, and the
    /// proven bound of each hot program printed. `LARP_CACHE_KEY_JOBS` threads
    /// (default 12).
    #[test]
    #[ignore = "a title's pipeline book named by LARP_CACHE_KEY_BOOK: run by hand"]
    fn mesh_bounds_over_the_book() {
        use std::collections::BTreeMap;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use crate::native::HwStage;

        let path = env("LARP_CACHE_KEY_BOOK").expect("LARP_CACHE_KEY_BOOK names created-shaders.bin");
        let bytes = std::fs::read(&path).expect("read the book");
        const TAG: &[u8; 8] = b"VICPSHD1";
        assert!(bytes.starts_with(TAG), "not a pipeline book");
        let mut containers = Vec::new();
        let mut at = TAG.len();
        let mut seen = std::collections::HashSet::new();
        while at + 4 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let Some(c) = bytes.get(at + 4..at + 4 + len) else { break };
            if seen.insert(blake3::hash(c)) {
                containers.push(c);
            }
            at += 4 + len;
        }
        const HOT: &[&str] = &[
            "a657e35d", "adc5c689", "df4b2c77", "89a62261", "ff2afa5e", "9b330a4c", "b7a81f5b", "903776ba", "cf43bdbf", "0a2ea81c",
            "fe660f2d", "56a84ca7", "ba8d52f4", "cf7742eb", "c89489af", "a6a6702e", "5bd95fde", "377b1b52",
        ];
        #[derive(Default)]
        struct Tally {
            mesh: usize,
            lowered: usize,
            kept: BTreeMap<&'static str, usize>,
            unaccounted: usize,
            not_translated: usize,
            off_differs: Vec<usize>,
            invalid_on: Vec<String>,
            invalid_off_too: Vec<String>,
            hot: Vec<String>,
        }
        let jobs: usize = env("LARP_CACHE_KEY_JOBS").and_then(|v| v.parse().ok()).unwrap_or(12).max(1);
        let next = AtomicUsize::new(0);
        let tally = Mutex::new(Tally::default());
        std::thread::scope(|scope| {
            for _ in 0..jobs {
                scope.spawn(|| {
                    let mut v = super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref())
                        .expect("no DXIL validator: the lowered translations are not checked");
                    let mut mine = Tally::default();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&c) = containers.get(i) else { break };
                        let Ok(parsed) = Container::parse(c) else { continue };
                        let Ok(native) = super::super::translated_program(&parsed) else { continue };
                        if native.stage != HwStage::Ms {
                            continue;
                        }
                        mine.mesh += 1;
                        let hash = format!("{:016x}", super::super::by_hash::hash(&parsed));
                        let plain = super::super::translate(c).map(|s| s.dxil).map_err(|e| e.to_string());
                        if plain.is_err() {
                            mine.not_translated += 1;
                            continue;
                        }
                        let off = {
                            let _o = DeclBoundsOverride::set(DECL_BOUNDS_OFF);
                            super::super::translate(c).map(|s| s.dxil).map_err(|e| e.to_string())
                        };
                        if plain != off {
                            mine.off_differs.push(i);
                        }
                        let on = {
                            let _o = DeclBoundsOverride::set(DECL_BOUNDS_ON);
                            super::super::xcost::LAST_DECL.set(None);
                            let r = super::super::translate(c).map(|s| s.dxil).map_err(|e| e.to_string());
                            (r, super::super::xcost::LAST_DECL.get())
                        };
                        let (on, form) = on;
                        let StageIo::Ms(ms) = &native.io else { unreachable!() };
                        let hot = HOT.iter().any(|h| hash.starts_with(h));
                        match form {
                            Some(Ok(())) => {
                                mine.lowered += 1;
                                if hot {
                                    let p = crate::spill::build(&native).expect("ir");
                                    let b = super::prove(&p, ms.max_vertices, ms.max_primitives, false).expect("proven");
                                    mine.hot.push(format!("{} {}/{} -> {}/{}", &hash[..8], ms.max_vertices, ms.max_primitives, b.vertices, b.primitives));
                                }
                                match on {
                                    Ok(dxil) => {
                                        let mut copy = dxil.clone();
                                        if let Err(e) = v.validate(&mut copy) {
                                            // refused off too? (not the switch's)
                                            let off_bad = off.as_ref().map(|d| { let mut c2 = d.clone(); v.validate(&mut c2).is_err() }).unwrap_or(true);
                                            if off_bad { mine.invalid_off_too.push(format!("{}: {e}", &hash[..8])); }
                                            else { mine.invalid_on.push(format!("{}: {e}", &hash[..8])); }
                                        }
                                    }
                                    Err(e) => mine.invalid_on.push(format!("{}: not translated on: {e}", &hash[..8])),
                                }
                            }
                            Some(Err(why)) => {
                                *mine.kept.entry(why).or_default() += 1;
                                if hot {
                                    mine.hot.push(format!("{} {}/{} kept ({why})", &hash[..8], ms.max_vertices, ms.max_primitives));
                                }
                                if on != off {
                                    mine.off_differs.push(i); // a kept program must be byte-identical
                                }
                            }
                            None => mine.unaccounted += 1,
                        }
                    }
                    let mut t = tally.lock().unwrap_or_else(|e| e.into_inner());
                    t.mesh += mine.mesh;
                    t.lowered += mine.lowered;
                    for (k, n) in mine.kept { *t.kept.entry(k).or_default() += n; }
                    t.unaccounted += mine.unaccounted;
                    t.not_translated += mine.not_translated;
                    t.off_differs.extend(mine.off_differs);
                    t.invalid_on.extend(mine.invalid_on);
                    t.invalid_off_too.extend(mine.invalid_off_too);
                    t.hot.extend(mine.hot);
                });
            }
        });
        let t = tally.into_inner().unwrap_or_else(|e| e.into_inner());
        let kept: usize = t.kept.values().sum();
        println!(
            "mesh decl bounds over the book: {} mesh programs ({} containers): lowered {}, kept {} {:?}, unaccounted {}, not translated {}, off differs in {}, invalid on {} {:?}, invalid off too {} {:?}",
            t.mesh, containers.len(), t.lowered, kept, t.kept, t.unaccounted, t.not_translated, t.off_differs.len(), t.invalid_on.len(), t.invalid_on, t.invalid_off_too.len(), t.invalid_off_too
        );
        let mut hot = t.hot.clone();
        hot.sort();
        for h in &hot {
            println!("  hot {h}");
        }
        assert!(t.mesh > 0, "no mesh program in the book: the check proves nothing");
        assert_eq!(t.unaccounted, 0, "a mesh program ended in no counter");
        assert_eq!(t.lowered + kept + t.not_translated, t.mesh, "lowered + kept + not translated != mesh");
        assert!(t.off_differs.is_empty(), "off differs from no switch in {} programs", t.off_differs.len());
        assert!(t.invalid_on.is_empty(), "lowered translations the validator refused: {:?}", t.invalid_on);
    }

    /// The mesh containers named by `LARP_OCC_JOBS` (`<label> ms <mesh> <pixel>` lines).
    fn ms_jobs() -> Vec<(String, String)> {
        let Some(file) = env("LARP_OCC_JOBS") else { return Vec::new() };
        std::fs::read_to_string(&file)
            .expect("jobs")
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                (w.len() >= 3 && w[1] == "ms").then(|| (w[0].to_owned(), w[2].to_owned()))
            })
            .collect()
    }

    /// Prints, for each mesh job of `LARP_OCC_JOBS`, the declared maxima, the
    /// proven bound (or the refusal), and the text of every block up to the
    /// allocation request's block (the count expression's path).
    #[test]
    #[ignore = "a title's mesh programs named by LARP_OCC_JOBS: a listing, by hand"]
    fn mesh_bounds_listing() {
        let jobs = ms_jobs();
        assert!(!jobs.is_empty(), "LARP_OCC_JOBS names no mesh job: the listing proves nothing");
        for (label, path) in jobs {
            let bytes = std::fs::read(&path).expect("container");
            let c = Container::parse(&bytes).expect("parse");
            let native = super::super::translated_program(&c).expect("native");
            let p = crate::spill::build(&native).expect("ir");
            let StageIo::Ms(ms) = &native.io else { continue };
            let proven = super::prove(&p, ms.max_vertices, ms.max_primitives, false);
            // The raw computed field bounds (against an unlimited declaration):
            // shows whether the counts clamp to the declaration or are unbounded.
            let raw = super::prove(&p, u32::MAX, u32::MAX, false);
            println!(
                "==== {label}: threads {} declared {}/{} lds {} outputs {} wave64 {} proven {:?} raw {:?}",
                ms.threads, ms.max_vertices, ms.max_primitives, ms.lds_bytes, ms.outputs.len(), p.wave64, proven, raw
            );
            let site = p.blocks.iter().position(|b| {
                b.insts.iter().any(|i| {
                    i.name() == "s_sendmsg"
                        && matches!(i.fields, crate::gfx10::Fields::Sopp { imm } if imm & 0xF == super::GS_ALLOC_REQ)
                })
            });
            let Some(site) = site else {
                println!("  no allocation request");
                continue;
            };
            for (n, b) in p.blocks.iter().enumerate() {
                if n > site + 1 {
                    break;
                }
                let alloc = b.insts.iter().any(|i| i.name() == "s_sendmsg");
                let keep = |i: &crate::ir::Inst| {
                    let n = i.name();
                    alloc
                        || n.starts_with("s_")
                        || n.contains("load")
                        || n.contains("readfirstlane")
                        || n.starts_with("v_and")
                        || n.starts_with("v_or")
                        || n.starts_with("v_xor")
                        || n.starts_with("v_min")
                        || n.starts_with("v_max")
                        || n.starts_with("v_bfe")
                        || n.starts_with("v_lsh")
                        || n.starts_with("v_ash")
                        || n.starts_with("v_cndmask")
                        || n.starts_with("v_mov")
                        || n.starts_with("v_add")
                        || n.starts_with("v_sub")
                        || n.starts_with("v_mul")
                };
                let shown: Vec<_> = b.insts.iter().filter(|i| keep(i)).collect();
                if shown.is_empty() && !alloc {
                    continue;
                }
                println!("  b{n} @{:#x} preds {:?} exit {:?} insts {}{}", b.offset, b.preds, b.exit, b.insts.len(), if alloc { " ALLOC" } else { "" });
                for i in shown {
                    println!("      {}   ; r {:?} w {:?}", i.machine.text(p.wave64), i.reads, i.writes);
                }
            }
        }
    }
}