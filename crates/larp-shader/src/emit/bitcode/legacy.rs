//! `LARP_LEGACY_MUL_PROVE=1` (`crate::emit::xcost`): a legacy multiply's zero guard
//! left out where the plain product has the same bits for every input.
//!
//! The lowering writes the console's `v_mul_legacy_f32` (and the multiply of
//! `v_mac_legacy` / `v_mad_legacy`) as `select(a == 0 || b == 0, +0, a * b)`
//! (`lower.rs` `legacy_mul`): D3D9's rule, `0 x anything = +0`. After the clean-up the
//! guard is that select, or `select(x == 0, +0, a * b)` with `x` one factor where the
//! other's compare folded (a constant factor that is not zero). The plain product
//! differs from it only where a factor compares equal to zero: there the product of a
//! zero is NaN with an infinity or a NaN, -0 with a factor of the other sign, and, on
//! a host that flushes denormals in the compare but not in the multiply, the product of
//! a denormal. So the select gives `a * b` for every input exactly when, for each
//! factor `x` the guard tests, with `o` the other:
//!
//! - `x` never compares equal to zero (a normal number, an infinity or a NaN: a
//!   constant such as the exponent of a `pow`); or
//! - the only value of `x` that compares equal to zero is +0 (never -0, never a
//!   denormal: so the host's denormal handling, which may differ between the compare
//!   and the multiply, does not matter), and `o` is never an infinity or a NaN and its
//!   sign bit is clear (+0 to the largest float): then `+0 x o = +0`.
//!
//! The facts are proved from how each value is made ([`Fact`]); anything else (a load,
//! a texture read, an integer reinterpreted) proves nothing and the guard stays. This
//! is the bit-exact class of the open upstream pull requests 1511 and 1967 (their
//! traps: a subnormal constant under flushing, `max(x, +0)` against -0, the minimum of
//! two magnitudes being zero under flushing) by its own rules, not their code.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::{Bin, Cast, Const, Module, Op, Term, TypeDef, V, pred};

/// What is known of a float value for every input of the program.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fact {
    /// Never an infinity or a NaN.
    pub finite: bool,
    /// The sign bit is clear for every value but a NaN (+0 to +infinity).
    pub pos: bool,
    /// Never a denormal.
    pub no_denorm: bool,
    /// Never -0.
    pub plus_zero: bool,
    /// Never a zero or a denormal (never equal to zero on any host).
    pub nonzero: bool,
    /// Where `finite`: an upper bound of the magnitude.
    pub max: f64,
}

impl Fact {
    pub(crate) const UNKNOWN: Fact =
        Fact { finite: false, pos: false, no_denorm: false, plus_zero: false, nonzero: false, max: f64::INFINITY };

    fn meet(self, o: Fact) -> Fact {
        Fact {
            finite: self.finite && o.finite,
            pos: self.pos && o.pos,
            no_denorm: self.no_denorm && o.no_denorm,
            plus_zero: self.plus_zero && o.plus_zero,
            nonzero: self.nonzero && o.nonzero,
            max: self.max.max(o.max),
        }
    }

    /// The fact of the float with these bits.
    pub(crate) fn of_bits(bits: u32) -> Fact {
        let x = f32::from_bits(bits);
        let exp = bits >> 23 & 0xFF;
        let mant = bits & 0x7F_FFFF;
        Fact {
            finite: x.is_finite(),
            pos: bits >> 31 == 0 && !x.is_nan(),
            no_denorm: exp != 0 || mant == 0,
            plus_zero: bits != 0x8000_0000,
            nonzero: exp != 0,
            max: f64::from(x.abs()),
        }
    }

    /// Finite with magnitude at most `max` (none above the largest float).
    fn bounded(max: f64) -> (bool, f64) {
        if max.is_finite() && max <= f64::from(f32::MAX) { (true, max) } else { (false, f64::INFINITY) }
    }
}

/// Whether the plain product equals the guard where `x`, one factor, compares equal to
/// zero and the guard tests it; `o` is the other factor (the module docs).
pub(crate) fn exact_when_zero(x: Fact, o: Fact) -> bool {
    x.nonzero || (x.no_denorm && x.plus_zero && o.finite && o.pos)
}

/// Guards seen and left out over the process (`LARP_LEGACY_MUL_PROVE=1`), for the
/// translation listing and the counted test.
static SEEN: AtomicU64 = AtomicU64::new(0);
static PROVEN: AtomicU64 = AtomicU64::new(0);

/// (guards seen, guards left out) by this pass since the start.
pub fn counts() -> (u64, u64) {
    (SEEN.load(Relaxed), PROVEN.load(Relaxed))
}

/// What one run of the pass found in a module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Proved {
    pub guards: u32,
    pub proven: u32,
}

// dx.op codes the facts read.
const FABS: i64 = 6;
const SATURATE: i64 = 7;
const COS: i64 = 12;
const SIN: i64 = 13;
const EXP: i64 = 21;
const FRC: i64 = 22;
const LOG: i64 = 23;
const SQRT: i64 = 24;
const FMAX: i64 = 35;
const FMIN: i64 = 36;
const FMAD: i64 = 46;

impl Module {
    fn is_float(&self, v: V) -> bool {
        self.types[self.type_of(v).0 as usize] == TypeDef::Float
    }

    fn float_bits(&self, v: V) -> Option<u32> {
        let V::Const(c) = v else { return None };
        match self.consts[c as usize].1 {
            Const::Float(bits) => Some(bits),
            _ => None,
        }
    }

    /// The dx.op code of a call, if `f` is a `dx.op` function and its first argument
    /// a constant.
    fn dx_op(&self, f: u32, args: &[V]) -> Option<i64> {
        if !self.funcs[f as usize].name.starts_with("dx.op.") {
            return None;
        }
        let V::Const(c) = *args.first()? else { return None };
        match self.consts[c as usize].1 {
            Const::Int(k) => Some(k),
            _ => None,
        }
    }

    /// The [`Fact`] of float value `v`.
    pub(crate) fn fact(&self, v: V, memo: &mut HashMap<V, Fact>, depth: u32) -> Fact {
        if let Some(bits) = self.float_bits(v) {
            return Fact::of_bits(bits);
        }
        let V::Inst(i) = v else { return Fact::UNKNOWN };
        if let Some(f) = memo.get(&v) {
            return *f;
        }
        if depth > 48 {
            return Fact::UNKNOWN;
        }
        // A value met again while its own fact is made (a loop's join) proves nothing.
        memo.insert(v, Fact::UNKNOWN);
        let f = self.fact_of(i, memo, depth + 1);
        memo.insert(v, f);
        f
    }

    fn fact_of(&self, i: u32, memo: &mut HashMap<V, Fact>, depth: u32) -> Fact {
        let u = Fact::UNKNOWN;
        let inst = &self.insts[i as usize];
        match &inst.op {
            Op::Cast(Cast::UiToFp, _) => Fact {
                finite: true,
                pos: true,
                no_denorm: true,
                plus_zero: true,
                nonzero: false,
                max: 4_294_967_296.0,
            },
            Op::Cast(Cast::SiToFp, _) => Fact {
                finite: true,
                pos: false,
                no_denorm: true,
                plus_zero: true,
                nonzero: false,
                max: 2_147_483_648.0,
            },
            Op::Cast(Cast::Bitcast, x) => {
                if let V::Const(c) = *x
                    && let Const::Int(k) = self.consts[c as usize].1
                {
                    return Fact::of_bits(k as u32);
                }
                // An integer masked: a clear sign bit, and below the infinities a bound.
                if let V::Inst(y) = *x
                    && let Op::Bin(Bin::And, p, q) = self.insts[y as usize].op
                    && let Some((_, k)) = self.int_k(q).or_else(|| self.int_k(p))
                {
                    let k = k as u32;
                    let pos = k >> 31 == 0;
                    let (finite, max) = if k < 0x7F80_0000 {
                        (true, f64::from(f32::from_bits(k)))
                    } else {
                        (false, f64::INFINITY)
                    };
                    return Fact { finite, pos, no_denorm: false, plus_zero: pos, nonzero: false, max };
                }
                u
            }
            Op::Bin(Bin::Mul, a, b) if self.is_float(*a) => {
                let (x, y) = (self.fact(*a, memo, depth), self.fact(*b, memo, depth));
                let (finite, max) = if x.finite && y.finite { Fact::bounded(x.max * y.max) } else { (false, f64::INFINITY) };
                let pos = x.pos && y.pos;
                Fact { finite, pos, no_denorm: false, plus_zero: pos, nonzero: false, max }
            }
            Op::Bin(Bin::Add, a, b) if self.is_float(*a) => {
                let (x, y) = (self.fact(*a, memo, depth), self.fact(*b, memo, depth));
                Self::sum(x, y)
            }
            Op::Select(_, t, f) => {
                let (x, y) = (self.fact(*t, memo, depth), self.fact(*f, memo, depth));
                x.meet(y)
            }
            Op::Phi(incoming) => {
                let mut r: Option<Fact> = None;
                for &(v, _) in incoming {
                    let f = self.fact(v, memo, depth);
                    r = Some(r.map_or(f, |r| r.meet(f)));
                }
                r.unwrap_or(u)
            }
            Op::Call(f, args) => {
                let Some(op) = self.dx_op(*f, args) else { return u };
                let arg = |k: usize, memo: &mut HashMap<V, Fact>| {
                    args.get(k).map_or(u, |&a| self.fact(a, memo, depth))
                };
                match op {
                    FABS => {
                        let x = arg(1, memo);
                        Fact { pos: true, plus_zero: true, ..x }
                    }
                    SATURATE => Fact { finite: true, max: 1.0, ..u },
                    COS | SIN | FRC => {
                        let x = arg(1, memo);
                        Fact { finite: x.finite, max: if x.finite { 1.0 } else { f64::INFINITY }, ..u }
                    }
                    EXP => {
                        let x = arg(1, memo);
                        let small = x.finite && x.max <= 126.0;
                        let (finite, max) = if small { (true, x.max.exp2()) } else { (false, f64::INFINITY) };
                        Fact { finite, pos: true, no_denorm: small, plus_zero: true, nonzero: small, max }
                    }
                    // log2 is +0 at 1 alone and never a denormal: |log2(x)| for x other
                    // than 1 is above 2^-24.
                    LOG => Fact { no_denorm: true, plus_zero: true, ..u },
                    SQRT => {
                        let x = arg(1, memo);
                        Fact {
                            finite: x.finite && x.pos,
                            pos: x.pos,
                            no_denorm: x.no_denorm,
                            plus_zero: x.plus_zero,
                            nonzero: x.nonzero && x.pos,
                            max: x.max.sqrt(),
                        }
                    }
                    FMAX => {
                        let (x, y) = (arg(1, memo), arg(2, memo));
                        // At least a positive normal number: so is the result.
                        let floor = |a: Fact, b: Fact| a.pos && a.nonzero && a.finite && b.finite;
                        if floor(x, y) || floor(y, x) {
                            Fact {
                                finite: true,
                                pos: true,
                                no_denorm: true,
                                plus_zero: true,
                                nonzero: true,
                                max: x.max.max(y.max),
                            }
                        } else {
                            u
                        }
                    }
                    FMIN => {
                        let (x, y) = (arg(1, memo), arg(2, memo));
                        Fact {
                            finite: x.finite && y.finite,
                            pos: x.pos && y.pos,
                            no_denorm: x.no_denorm && y.no_denorm,
                            plus_zero: x.plus_zero && y.plus_zero,
                            nonzero: false,
                            max: x.max.min(y.max),
                        }
                    }
                    FMAD => {
                        let (a, b, c) = (arg(1, memo), arg(2, memo), arg(3, memo));
                        let (finite, max) =
                            if a.finite && b.finite { Fact::bounded(a.max * b.max) } else { (false, f64::INFINITY) };
                        let pos = a.pos && b.pos;
                        let product = Fact { finite, pos, no_denorm: false, plus_zero: pos, nonzero: false, max };
                        Self::sum(product, c)
                    }
                    _ => u,
                }
            }
            _ => u,
        }
    }

    fn sum(x: Fact, y: Fact) -> Fact {
        let (finite, max) = if x.finite && y.finite { Fact::bounded(x.max + y.max) } else { (false, f64::INFINITY) };
        let pos = x.pos && y.pos;
        // Of two values whose sign bits are clear the sum is at least the larger.
        let no_denorm = pos && x.no_denorm && y.no_denorm;
        Fact {
            finite,
            pos,
            no_denorm,
            plus_zero: x.plus_zero || y.plus_zero,
            nonzero: no_denorm && (x.nonzero || y.nonzero),
            max,
        }
    }

    /// The factor a compare of a guard tests: `fcmp oeq x, +0`.
    fn zero_test(&self, c: V) -> Option<V> {
        let V::Inst(i) = c else { return None };
        match self.insts[i as usize].op {
            Op::Cmp(pred::OEQ, x, k) if self.float_bits(k) == Some(0) => Some(x),
            Op::Cmp(pred::OEQ, k, x) if self.float_bits(k) == Some(0) => Some(x),
            _ => None,
        }
    }

    /// The guarded product a select is, if it is one: `(product, a, b, tests a, tests b)`.
    fn guard(&self, s: u32) -> Option<(V, V, V, bool, bool)> {
        let Op::Select(c, t, f) = self.insts[s as usize].op else { return None };
        if self.float_bits(t) != Some(0) {
            return None;
        }
        let V::Inst(m) = f else { return None };
        let Op::Bin(Bin::Mul, a, b) = self.insts[m as usize].op else { return None };
        if !self.is_float(a) {
            return None;
        }
        // The compares of the condition: one, or two joined by `or`; each tests a factor.
        let tested: Vec<V> = match self.zero_test(c) {
            Some(x) => vec![x],
            None => {
                let V::Inst(o) = c else { return None };
                let Op::Bin(Bin::Or, p, q) = self.insts[o as usize].op else { return None };
                vec![self.zero_test(p)?, self.zero_test(q)?]
            }
        };
        if tested.iter().any(|&x| x != a && x != b) {
            return None;
        }
        let (ta, tb) = (tested.contains(&a), tested.contains(&b));
        Some((f, a, b, ta, tb))
    }

    /// The pass: every guard proved needless reads as its product.
    pub(crate) fn prove_legacy_muls(&mut self) -> Proved {
        // Tests only (GPU-RECOMPILE-1, `xcost::SPEC_*`, 0 outside tests): `SPEC_PROBE_LEGACY`
        // leaves out every guard, proved or not (an upper bound of the guard's cost, NOT
        // exact); `SPEC_PLANT` makes each product left bare a sum (the must-fail control).
        let bits = crate::emit::xcost::spec_test_bits();
        let probe = bits & crate::emit::xcost::SPEC_PROBE_LEGACY != 0;
        let plant = bits & crate::emit::xcost::SPEC_PLANT != 0;
        let mut planted: Vec<(u32, V, V)> = Vec::new();
        let reached = self.reached();
        let mut memo = HashMap::new();
        let mut repl: HashMap<u32, V> = HashMap::new();
        let mut found = Proved::default();
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &s in &blk.body {
                let Some((product, a, bb, ta, tb)) = self.guard(s) else { continue };
                found.guards += 1;
                let (fa, fb) = (self.fact(a, &mut memo, 0), self.fact(bb, &mut memo, 0));
                let ok = (!ta || exact_when_zero(fa, fb)) && (!tb || exact_when_zero(fb, fa));
                if ok || probe {
                    found.proven += 1;
                    repl.insert(s, product);
                    if plant && let V::Inst(m) = product {
                        planted.push((m, a, bb));
                    }
                }
            }
        }
        SEEN.fetch_add(u64::from(found.guards), Relaxed);
        PROVEN.fetch_add(u64::from(found.proven), Relaxed);
        for (m, a, b) in planted {
            self.insts[m as usize].op = Op::Bin(Bin::Add, a, b);
        }
        if repl.is_empty() {
            return found;
        }
        let map = |v: V| match v {
            V::Inst(i) => repl.get(&i).copied().unwrap_or(v),
            _ => v,
        };
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(map(c), t, f));
            }
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                super::opt::map_operands(&mut insts[i as usize].op, map);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZERO: u32 = 0;
    const NEG_ZERO: u32 = 0x8000_0000;
    const DENORM: u32 = 1;
    const NEG_DENORM: u32 = 0x8000_0001;
    const INF: u32 = 0x7F80_0000;
    const NAN: u32 = 0x7FC0_0000;

    /// The guard and the plain product on a host whose compare flushes denormals
    /// (`ftz_cmp`) and whose multiply does (`ftz_mul`), as bits.
    fn legacy(a: u32, b: u32, ftz_cmp: bool, ftz_mul: bool) -> (u32, u32) {
        let flush = |x: u32, ftz: bool| if ftz && x & 0x7F80_0000 == 0 { x & 0x8000_0000 } else { x };
        let z = |x: u32| f32::from_bits(flush(x, ftz_cmp)) == 0.0;
        let p = (f32::from_bits(flush(a, ftz_mul)) * f32::from_bits(flush(b, ftz_mul))).to_bits();
        let p = flush(p, ftz_mul);
        (if z(a) || z(b) { 0 } else { p }, p)
    }

    /// Values of a class: every exponent edge, and every 61st pattern elsewhere.
    fn patterns() -> Vec<u32> {
        let mut v: Vec<u32> = (0..=u32::MAX).step_by(61 * 65_537).collect();
        for e in [0u32, 1, 2, 126, 127, 128, 253, 254, 255] {
            for m in [0u32, 1, 2, 0x3F_FFFF, 0x40_0000, 0x7F_FFFE, 0x7F_FFFF] {
                for s in [0u32, 1] {
                    v.push(s << 31 | e << 23 | m);
                }
            }
        }
        v
    }

    /// The values a fact admits, of [`patterns`].
    fn admitted(f: Fact) -> Vec<u32> {
        patterns()
            .into_iter()
            .filter(|&x| {
                let v = f32::from_bits(x);
                let exp = x >> 23 & 0xFF;
                (!f.finite || v.is_finite())
                    && (!f.pos || (x >> 31 == 0 && !v.is_nan()))
                    && (!f.no_denorm || exp != 0 || x & 0x7F_FFFF == 0)
                    && (!f.plus_zero || x != NEG_ZERO)
                    && (!f.nonzero || exp != 0)
                    && (!f.finite || f64::from(v.abs()) <= f.max)
            })
            .collect()
    }

    /// Where [`exact_when_zero`] holds for both factors, the guard and the plain
    /// product agree on every admitted pair under every flushing combination.
    fn check_rule(rule: impl Fn(Fact, Fact) -> bool, facts: &[Fact]) -> Option<(u32, u32)> {
        for &fa in facts {
            for &fb in facts {
                if !(rule(fa, fb) && rule(fb, fa)) {
                    continue;
                }
                let (va, vb) = (admitted(fa), admitted(fb));
                // Every zero, denormal, infinity and NaN pattern, and a sample of the rest.
                let edge = |x: u32| matches!(x >> 23 & 0xFF, 0 | 255);
                let pick = |v: &[u32], n: usize| -> Vec<u32> {
                    v.iter().enumerate().filter(|&(i, &x)| i % n == 0 || edge(x)).map(|(_, &x)| x).collect()
                };
                let (va, vb) = (pick(&va, 7), pick(&vb, 5));
                for &a in &va {
                    for &b in &vb {
                        for (fc, fm) in [(false, false), (true, true), (true, false), (false, true)] {
                            let (g, p) = legacy(a, b, fc, fm);
                            if g != p {
                                return Some((a, b));
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn facts() -> Vec<Fact> {
        let u = Fact::UNKNOWN;
        vec![
            u,
            Fact::of_bits(1.5f32.to_bits()),
            Fact::of_bits((-2.0f32).to_bits()),
            Fact::of_bits(ZERO),
            Fact::of_bits(NEG_ZERO),
            Fact::of_bits(DENORM),
            Fact::of_bits(NEG_DENORM),
            Fact::of_bits(INF),
            Fact::of_bits(NAN),
            // log2's
            Fact { no_denorm: true, plus_zero: true, ..u },
            // an unsigned integer's
            Fact { finite: true, pos: true, no_denorm: true, plus_zero: true, nonzero: false, max: 4.3e9 },
            // a saturated value's
            Fact { finite: true, max: 1.0, ..u },
            // a product of two non-negative bounded values
            Fact { finite: true, pos: true, no_denorm: false, plus_zero: true, nonzero: false, max: 10.0 },
        ]
    }

    #[test]
    fn the_rule_is_exact_over_every_class_and_flushing_mode() {
        assert_eq!(check_rule(exact_when_zero, &facts()), None);
    }

    /// Planted wrong rules: each must be caught.
    #[test]
    fn planted_wrong_rules_are_caught() {
        // No finiteness bound on the other factor.
        let no_finite = |x: Fact, o: Fact| x.nonzero || (x.no_denorm && x.plus_zero && o.pos);
        assert!(check_rule(no_finite, &facts()).is_some(), "an infinite other factor was not caught");
        // A denormal accepted as never equal to zero.
        let denorm_nonzero = |x: Fact, o: Fact| {
            x.nonzero || x.max > 0.0 && x.max < 1e-38 || (x.no_denorm && x.plus_zero && o.finite && o.pos)
        };
        assert!(check_rule(denorm_nonzero, &facts()).is_some(), "a denormal constant was not caught");
        // -0 accepted.
        let minus_zero = |x: Fact, o: Fact| x.nonzero || (x.no_denorm && o.finite && o.pos);
        assert!(check_rule(minus_zero, &facts()).is_some(), "-0 was not caught");
        // A negative other factor accepted.
        let negative = |x: Fact, o: Fact| x.nonzero || (x.no_denorm && x.plus_zero && o.finite);
        assert!(check_rule(negative, &facts()).is_some(), "a negative factor was not caught");
    }
}
