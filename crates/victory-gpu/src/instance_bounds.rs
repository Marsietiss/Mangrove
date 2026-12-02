/// One bit per byte of the 24 actually used 32-bit words in the two branch-bound transforms.
/// Bits 12..15 of each 16-byte column are padding from this witness's point of view.
pub fn lanes(base:usize,op:usize,n:usize)->u128{
 if n==0||op.checked_add(n).is_none()||base.checked_add(124).is_none(){return 0}
 let a=op.max(base);let z=(op+n).min(base+124);if a>=z{return 0}
 let a=a-base;let z=z-base;let run=(u128::MAX>> (128-(z-a)))<<a;run&0x0fff0fff0fff0fff0fff0fff0fff0fffu128
}
