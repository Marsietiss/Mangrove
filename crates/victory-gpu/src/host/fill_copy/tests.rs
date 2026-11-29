use super::*;
use crate::host::join_ranges;

fn old_candidates(steps: &[Vec<(Step, bool, bool)>]) -> Vec<Range> {
    let mut reads = Vec::new();
    for list in steps {
        for (step, taken, titles) in list {
            match *step {
                Step::Copy(_, src, len) | Step::Fill(_, src, len, _) if !taken => {
                    if !(matches!(step, Step::Fill(..)) && *titles) {
                        reads.push((src, len));
                    }
                }
                _ => {}
            }
        }
    }
    reads
}

fn candidates(lists: &[Vec<(Step, bool, bool)>]) -> Vec<Range> {
    let mut reads = Vec::new();
    for list in lists {
        collect_steps(list.iter().map(|(step, _, _)| step), |i| list[i].1, |i, _, _| list[i].2, &mut reads);
    }
    reads
}

#[test]
fn fill_copy_randomized_equivalence() {
    let mut seed = 0x6389fa14e58d7c01u64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for case in 0..4096 {
        let mut by = Vec::new();
        let extent = [16, 64, 512, 4096][case % 4];
        for copy in 0..pick(24) {
            let mut ranges = Vec::new();
            join_ranges(&mut ranges, (0..pick(10)).map(|_| {
                let start = pick(extent);
                (start, start + pick(18))
            }));
            // ID 0 is texel write-back. Occasionally include the no-copy sentinel itself.
            let copy = if copy == 1 && case % 7 == 0 { u64::MAX } else { copy as u64 };
            by.push(CopyWrites { copy, span: (0, extent as u64), ranges });
        }
        let mut lists = Vec::new();
        for _ in 0..pick(5) {
            let mut steps = Vec::new();
            for _ in 0..pick(22) {
                let (src, len) = (pick(extent + 24), pick(25));
                let step = match pick(3) {
                    0 => Step::Copy(0, src, len),
                    1 => Step::Fill(0, src, len, None),
                    _ => Step::Run(Box::new(|| {})),
                };
                steps.push((step, pick(3) == 0, pick(3) == 0));
            }
            lists.push(steps);
        }
        let expected_candidates = old_candidates(&lists);
        let reads = candidates(&lists);
        assert_eq!(reads, expected_candidates, "step selection, case {case}");
        let expected = fill_copy_reads(&by, expected_candidates);
        let got = Snapshot::new(&by, true).matching_reads(reads);
        assert_eq!(got.is_empty(), expected.is_empty(), "wait decision, case {case}");
        assert_eq!(got, expected, "selected full ranges in step order, case {case}");
    }
}

#[test]
fn fill_copy_bounds_and_writers_match_the_old_wait_set() {
    // add_copy_writes supplies sorted, joined ranges even when one writer
    // declares unsorted, overlapping input. Across writers they may overlap.
    let mut ranges = Vec::new();
    join_ranges(&mut ranges, [(22, 29), (10, 25), (8, 12)]);
    let by = [
        CopyWrites { copy: 5, span: (0, 0), ranges },
        CopyWrites { copy: 6, span: (0, 0), ranges: vec![(12, 18), (31, 34)] },
        CopyWrites { copy: 0, span: (0, 0), ranges: vec![(100, 120)] },
    ];
    // Hypothetical texture-only mark present in written but not in by_copy.
    let written = [(8, 29), (31, 34), (70, 80), (100, 120)];
    assert!(super::super::touches(&written, 72, 74));
    for reads in [vec![], vec![(0, 8), (29, 2), (34, 1), (21, 4), (72, 2), (101, 3), (31, 0)]] {
        let expected = fill_copy_reads(&by, reads.clone());
        let actual = Snapshot::new(&by, true).matching_reads(reads);
        assert_eq!(actual, expected);
        assert!(actual.iter().all(|r| r.2 != 72));
    }
}

#[test]
fn fill_copy_live_flip_keeps_wait_decisions() {
    let live = crate::perf::FILL_COPY_LEAN.fresh_for_test();
    let mut by = vec![CopyWrites { copy: 0, span: (0, 0), ranges: vec![(10, 20), (30, 40)] }];
    let reads = vec![(0, 10), (9, 2), (10, 0), (19, 12), (40, 2), (9, 2)];
    let old = fill_copy_reads(&by, reads.clone());
    assert_eq!(old.len(), 3);
    let mut pending = None;
    for (mode, lean_expected) in [("0", false), ("1", true), ("0", false), ("1", true)] {
        live.set(mode).unwrap();
        let (lean, _) = live.fill_copy_options();
        assert_eq!(lean, lean_expected);
        let snapshot = Snapshot::new(&by, lean);
        assert_eq!(matches!(snapshot, Snapshot::Flat(..)), lean_expected);
        assert_eq!(snapshot.matching_reads(reads.clone()), old);
        if lean {
            pending = Some(Snapshot::new(&by, lean));
        } else if let Some(pending) = pending.take() {
            assert_eq!(pending.matching_reads(reads.clone()), old, "the off flip cannot alter an outstanding snapshot");
        }
    }
    by.clear(); // A concurrent relay may have retired these writers after the snapshot.
    live.set("0").unwrap();
    assert_eq!(pending.unwrap().matching_reads(reads.clone()), old);
    assert!(Snapshot::new(&by, live.fill_copy_options().0).matching_reads(reads).is_empty());
}

#[test]
fn fill_copy_sentinel_does_not_wait_on_its_own_ranges() {
    let by = [
        CopyWrites { copy: 0, span: (0, 0), ranges: vec![(10, 20)] },
        CopyWrites { copy: u64::MAX, span: (0, 0), ranges: vec![(10, 20)] },
    ];
    let snapshot = Snapshot::new(&by, true);
    assert!(snapshot.matching_reads(vec![(12, 4)]).is_empty());
}
