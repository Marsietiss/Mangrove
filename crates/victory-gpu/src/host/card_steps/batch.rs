type Span = (usize, usize);

/// Certify a band where every nonempty read sees the same holder: one
/// writer covers the band, the backing holds all of it, and no different
/// writer touches it. If we cannot certify a read, the serial holder
/// lookup still decides it (including refusal order and registry lookup).
pub(super) fn holder_band<T, K: Eq>(
    writers: &[T],
    read: Span,
    range: impl Fn(&T) -> Span,
    key: impl Fn(&T) -> Option<K>,
    bounds: impl Fn(&T) -> Option<Span>,
) -> Option<(usize, Span)> {
    let (i, anchor) = writers.iter().enumerate().find(|(_, w)| {
        let (lo, hi) = range(w);
        lo <= read.0 && read.1 <= hi && key(w).is_some()
    })?;
    let backing = key(anchor)?;
    let (lo, hi) = bounds(anchor)?;
    let (from, to) = range(anchor);
    let mut band = (lo.max(from), hi.min(to));
    for other in writers {
        if key(other).as_ref() == Some(&backing) {
            continue;
        }
        let (from, to) = range(other);
        if to <= read.0 {
            band.0 = band.0.max(to);
        } else if from >= read.1 {
            band.1 = band.1.min(from);
        } else {
            return None;
        }
    }
    (band.0 <= read.0 && read.1 <= band.1).then_some((i, band))
}

/// Never move a copy across another command or bridge padding in either
/// buffer. Each side of a level's barrier has its own output vector.
pub(super) fn append_copy<'a, R>(
    out: &mut Vec<(&'a R, u64, u64, u64)>,
    copy: (&'a R, u64, u64, u64),
    same_resource: impl Fn(&R, &R) -> bool,
) {
    if let Some(last) = out.last_mut()
        && last.1 + last.3 == copy.1
        && last.2 + last.3 == copy.2
        && same_resource(last.0, copy.0)
    {
        last.3 += copy.3;
    } else {
        out.push(copy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Writer(Span, Option<usize>);

    fn span(key: usize) -> Span {
        [(8, 92), (24, 78), (58, 110)][key]
    }

    fn overlaps(a: Span, b: Span) -> bool {
        a.0 < b.1 && b.0 < a.1
    }

    fn covers(a: Span, b: Span) -> bool {
        a.0 <= b.0 && b.1 <= a.1
    }

    // Serial holder oracle: mirror legacy's iteration and refusal order,
    // with a deterministic stand-in for the registry's backing lookup.
    fn legacy(ws: &[Writer], read: Span) -> Result<usize, &'static str> {
        let mut found = None;
        for w in ws.iter().filter(|w| overlaps(w.0, read)) {
            let key = w.1.ok_or("readback")?;
            if found.is_some_and(|f| f != key) {
                return Err("two copies");
            }
            found = Some(key);
        }
        let key = found
            .or_else(|| (0..3).find(|&k| covers(span(k), read)))
            .ok_or("missing")?;
        covers(span(key), read).then_some(key).ok_or("partial")
    }

    #[test]
    fn groups_share_a_backing_but_never_cross_another_writer() {
        let ws = [
            Writer((8, 92), Some(0)),
            Writer((48, 55), Some(1)),
            Writer((69, 71), None),
        ];
        let band = |read| holder_band(&ws, read, |w| w.0, |w| w.1, |w| w.1.map(span));
        assert_eq!(band((8, 16)), Some((0, (8, 48))));
        assert_eq!(band((55, 69)), Some((0, (55, 69))));
        assert_eq!(band((68, 70)), None);
        assert_eq!(band((44, 51)), None);
    }

    #[test]
    fn card_commands_coalesce_only_when_both_offsets_are_adjacent() {
        let mut out = Vec::new();
        for cmd in [
            (&0, 10, 0, 4),
            (&0, 14, 4, 4),
            (&0, 18, 9, 4),
            (&1, 22, 13, 4),
            (&1, 27, 17, 4),
        ] {
            append_copy(&mut out, cmd, |a, b| a == b);
        }
        assert_eq!(
            out,
            [
                (&0, 10, 0, 8),
                (&0, 18, 9, 4),
                (&1, 22, 13, 4),
                (&1, 27, 17, 4)
            ]
        );
    }

    #[test]
    fn seeded_fill_batches_match_serial_decisions_and_ordered_bytes() {
        let mut state: u32 = 0x1879_6349;
        let mut rng = |n: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % n) as usize
        };
        let keys = [0, 1, 2];
        let mut hits = 0;
        let mut merged = 0;
        for case in 0..1000 {
            let mut ws = vec![Writer((8, 92), Some(0))];
            for _ in 0..rng(8) {
                let at = rng(108);
                let key = rng(4);
                ws.push(Writer((at, at + rng(26)), (key < 3).then_some(key)));
            }
            if case % 4 == 1 {
                ws.reverse();
            } else if case % 4 == 2 {
                ws.remove(0);
            }
            let mut cache = None;
            let mut old_ops = Vec::new();
            let mut new_ops = Vec::new();
            let (mut next, mut dst) = (8usize, 0usize);
            for _ in 0..(8 + rng(40)) {
                let at = match rng(4) {
                    0 => rng(100),
                    1 => next.saturating_sub(4),
                    _ => next,
                };
                let len = [4, 4, 8, 12][rng(4)];
                let read = (at, at + len);
                next = read.1;
                let old = legacy(&ws, read);
                let new = if let Some((key, _)) = cache.filter(|&(_, band)| covers(band, read)) {
                    hits += 1;
                    Ok(key)
                } else if let Some((writer, band)) =
                    holder_band(&ws, read, |w| w.0, |w| w.1, |w| w.1.map(span))
                {
                    let key = ws[writer].1.unwrap();
                    cache = Some((key, band));
                    Ok(key)
                } else {
                    legacy(&ws, read)
                };
                assert_eq!(old, new, "case {case}, read {read:?}");
                if let Ok(key) = old {
                    old_ops.push((&keys[key], at as u64, dst as u64, len as u64));
                }
                if let Ok(key) = new {
                    append_copy(
                        &mut new_ops,
                        (&keys[key], at as u64, dst as u64, len as u64),
                        |a, b| a == b,
                    );
                }
                dst += len + rng(2) * 4; // model aligned destinations with holes
                if rng(11) == 0 {
                    // A chosen title Copy adds a writer; no band survives it.
                    ws.push(Writer((at, at + len), Some(rng(3))));
                    cache = None;
                }
            }
            let expand = |ops: Vec<(&usize, u64, u64, u64)>| {
                ops.into_iter()
                    .flat_map(|(key, src, dst, len)| {
                        (0..len).map(move |i| (*key, src + i, dst + i))
                    })
                    .collect::<Vec<_>>()
            };
            merged += old_ops.len() - new_ops.len();
            assert_eq!(
                expand(old_ops),
                expand(new_ops),
                "ordered bytes in case {case}"
            );
        }
        assert!(hits > 1000 && merged > 100, "hits={hits} merged={merged}");
    }
}
