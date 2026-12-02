// A transport corroboration is not an exclusive-writer proof or a logical object key.
#[derive(Clone, Default, Debug)]
pub(crate) struct Words {
    pub copy: u32,
    pub scatter: u32,
    pub v: [u32; 24],
}
pub(crate) fn lane(i: usize) -> usize {
    16 * (i / 3) + 4 * (i % 3)
}
pub(crate) fn gather(
    base: usize,
    runs: &[(usize, u64, usize)],
    dirty: &[(usize, usize)],
    pairs: (u64, u32),
    scatter: bool,
    mut read: impl FnMut(u64) -> Option<u32>,
) -> Result<Words, &'static str> {
    if dirty.len() > 16384 || runs.len() > dirty.len() || base.checked_add(124).is_none() {
        return Err("layout_budget_or_overflow");
    }
    let (mut end, mut k, mut count) = (0, 0, 0u64);
    let mut out = Words::default();
    for &(a, b) in dirty {
        if a >= b || a < end {
            return Err("unordered_or_overlapping_dirty");
        }
        end = b;
        let n = b - a;
        let short = n <= 256 && a % 4 == 0 && n % 4 == 0;
        let src = if short {
            let at = pairs
                .0
                .checked_add(count.checked_mul(8).ok_or("pair_overflow")?)
                .ok_or("pair_overflow")?;
            count = count.checked_add((n / 4) as u64).ok_or("pair_overflow")?;
            at
        } else {
            let &(x, src, length) = runs.get(k).ok_or("missing_native_copy")?;
            k += 1;
            if (x, length) != (a, n) {
                return Err("native_copy_extent");
            }
            src
        };
        if b <= base || a >= base + 124 || short && !scatter {
            continue;
        }
        for i in 0..24 {
            let target = base + lane(i);
            if target < a || target + 4 > b {
                continue;
            }
            let delta = (target - a) as u64;
            if short {
                let entry = src
                    .checked_add(delta.checked_mul(2).ok_or("scatter_overflow")?)
                    .ok_or("scatter_overflow")?;
                if entry > u64::from(u32::MAX) - 7
                    || target > u32::MAX as usize
                    || read(entry).ok_or("pair_outside_upload")? as usize != target
                {
                    return Err("scatter_destination_or_address");
                }
                out.v[i] = read(entry + 4).ok_or("pair_value_outside_upload")?;
                out.scatter |= 1 << i;
            } else {
                out.v[i] = read(src.checked_add(delta).ok_or("copy_overflow")?)
                    .ok_or("copy_outside_upload")?;
                out.copy |= 1 << i
            }
        }
    }
    if k != runs.len() || count != u64::from(pairs.1) {
        return Err("native_layout_count");
    }
    Ok(out)
}
pub(crate) fn confirm(
    w: &Words,
    cpu: &[u32; 24],
    current: Option<&[u32; 12]>,
    previous: Option<&[u32; 12]>,
    goal: u64,
    done: u64,
) -> Option<u32> {
    if goal == 0 || done == u64::MAX || done < goal {
        return None;
    }
    let m = w.copy | w.scatter;
    Some((0..24).fold(0, |r, i| {
        let src = if i < 12 { current } else { previous };
        if m & (1 << i) != 0 && w.v[i] == cpu[i] && src.is_some_and(|v| v[i % 12] == w.v[i]) {
            r | 1 << i
        } else {
            r
        }
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn r14v_transfer_long_run_uses_the_owned_offset_skips_pad() {
        let mut mem = [0u8; 192];
        for i in 0..24 {
            let x = 200 + i as u32;
            let at = 32 + lane(i);
            mem[at..at + 4].copy_from_slice(&x.to_le_bytes());
        }
        let r = gather(320, &[(320, 32, 512)], &[(320, 832)], (0, 0), false, |at| {
            read(&mem, at)
        })
        .unwrap();
        assert_eq!(r.copy, 0xffffff);
        assert_eq!(r.scatter, 0);
        assert_eq!(r.v[23], 223);
    }
    fn read(mem: &[u8], i: u64) -> Option<u32> {
        let i = usize::try_from(i).ok()?;
        Some(u32::from_le_bytes(
            mem.get(i..i.checked_add(4)?)?.try_into().ok()?,
        ))
    }
    #[test]
    fn r14v_transfer_scatter_requires_actual_dispatch_and_uploaded_dst_byte_offset() {
        let make = |at: u64| match at {
            0 => Some(316),
            4 => Some(123),
            8 => Some(320),
            12 => Some(55),
            _ => None,
        };
        let r = gather(320, &[], &[(316, 324)], (0, 2), true, make).unwrap();
        assert_eq!((r.scatter, r.v[0]), (1, 55));
        assert_eq!(
            gather(320, &[], &[(316, 324)], (0, 2), false, make)
                .unwrap()
                .scatter,
            0
        );
        assert!(
            gather(320, &[], &[(316, 324)], (0, 2), true, |at| if at == 8 {
                Some(4)
            } else {
                make(at)
            })
            .is_err()
        );
    }
    #[test]
    fn r14v_transfer_rejects_duplicate_range_and_partial_words() {
        assert!(
            gather(
                0,
                &[(0, 0, 511), (0, 512, 511)],
                &[(0, 511), (0, 511)],
                (0, 0),
                false,
                |_| Some(0)
            )
            .is_err()
        );
        let r = gather(32, &[(33, 1, 5)], &[(33, 38)], (0, 0), false, |_| Some(1)).unwrap();
        assert_eq!(r.copy, 0);
    }
    #[test]
    fn r14v_transfer_fenced_lane_must_match_guarded_cpu_upload_and_real_branch() {
        let mut r = Words { copy: 3, ..Words::default() };
        r.v[0] = 9;
        r.v[1] = 12;
        let mut cpu = [8; 24];
        cpu[0] = 9;
        cpu[1] = 12;
        let mut cur = [0; 12];
        cur[0] = 9;
        cur[1] = 11;
        assert_eq!(confirm(&r, &cpu, Some(&cur), None, 31, 32), Some(1));
        for (v, d) in [(31, 30), (31, u64::MAX), (0, 0)] {
            assert_eq!(confirm(&r, &cpu, Some(&cur), None, v, d), None)
        }
        assert_eq!(confirm(&r, &[0; 24], Some(&cur), None, 31, 32), Some(0));
        assert_eq!(confirm(&r, &cpu, None, None, 31, 32), Some(0));
    }
}

#[cfg(test)]
mod order_tests {
    use super::*;
    #[test]
    fn r14v_transfer_post_upload_writer_rejects_even_one_byte_but_not_padding() {
        assert_eq!(overlap(320, 323, 1), 1);
        assert_eq!(overlap(320, 332, 4), 0);
        assert_eq!(overlap(320, 382, 4), 1 << 12);
        assert_eq!(overlap(320, 352, 1), 1 << 6);
    }
    #[test]
    fn r14v_transfer_same_fence_overlay_or_replayed_cut_is_not_a_qualified_lane() {
        assert_eq!(qualified(7, 0b010, 1, 1, (4, 99), (4, 99)), 5);
        for (c, r, planned, real) in [
            (2, 1, (4, 99), (4, 99)),
            (1, 2, (4, 99), (4, 99)),
            (1, 1, (4, 98), (4, 99)),
            (1, 1, (4, 99), (7, 99)),
        ] {
            assert_eq!(qualified(7, 0, c, r, planned, real), 0);
        }
    }
}
// A refresh_from_writers copy is known to sit after the mirror prelude. Even a one-byte overlay removes that lane.
pub(crate) fn overlap(base: usize, at: u64, n: u64) -> u32 {
    let Some(end) = at.checked_add(n) else {
        return 0xffffff;
    };
    (0..24).fold(0, |m, i| {
        let Some(x) = (base as u64).checked_add(lane(i) as u64) else {
            return 0xffffff;
        };
        if n != 0 && at < x.saturating_add(4) && x < end {
            m | 1 << i
        } else {
            m
        }
    })
}
pub(crate) fn qualified(
    equal: u32,
    veto: u32,
    list_count: usize,
    bind_count: usize,
    seed: (usize, u64),
    draw: (usize, u64),
) -> u32 {
    if list_count == 1 && bind_count == 1 && seed.0 != 0 && seed.1 != 0 && seed == draw {
        equal & !veto
    } else {
        0
    }
}
#[cfg(test)]
mod pipeline_test {
    use super::*;
    #[test]
    fn r14v_transfer_end_to_end_24_verified_noncontiguous_lanes_are_not_a_logical_edge() {
        let base = 0x2100usize;
        let mut owned = [0u32; 128];
        let guarded = std::array::from_fn::<_, 24, _>(|i| 0xdead0000 + i as u32);
        for i in 0..24 {
            owned[lane(i) / 4] = guarded[i]
        }
        // Cuts three dwords/column, with padding deliberately unlike the measured source.
        for i in 0..8 {
            owned[4 * i + 3] = 0xbad
        }
        let r = gather(
            base,
            &[(base, 0, 512)],
            &[(base, base + 512)],
            (0, 0),
            false,
            |at| owned.get(at as usize / 4).copied(),
        )
        .unwrap();
        let cur = [&guarded[..12], &guarded[12..]];
        let prev: &[u32; 12] = cur[1].try_into().unwrap();
        let cur: &[u32; 12] = cur[0].try_into().unwrap();
        let equal = confirm(&r, &guarded, Some(cur), Some(prev), 40, 40).unwrap();
        assert_eq!(equal, 0xffffff);
        let veto = overlap(base, base as u64 + 64, 4);
        assert_eq!(qualified(equal, veto, 1, 1, (3, 40), (3, 40)), 0xffefff);
        assert_eq!(confirm(&r, &guarded, Some(cur), None, 40, 40), Some(0xfff));
    }
}
