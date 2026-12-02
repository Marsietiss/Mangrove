use super::*;
const Q: usize = 11;
const F: u64 = 17;
const PIX: [u32; 2] = [0x3f25_c5a2, 0x3a39_d8b1]; // arbitrary non-reciprocal bits

#[test]
fn exactly_one_copy_before_matching_execution_only() {
    let mut l = Ledger::default();
    assert!(l.start(0, 65536));
    l.finish(Some(PIX));
    assert_eq!(l.outcome(Q, F, PIX), "missing_submit_cut");
    l.cut(Q, F, 1);
    assert_eq!(l.outcome(Q, F, PIX), "same_bits");
    assert_eq!(l.outcome(Q, F, [0, 0]), "different_bits");
    assert_eq!(l.outcome(Q + 1, F, PIX), "different_submit");
    assert_eq!(l.outcome(Q, F + 1, PIX), "different_submit");
}

#[test]
fn partial_ranges_never_combine_into_a_measurement() {
    for (off, n) in [(0, 3), (2, 8), (4, 4), (7, 1), (0, 65537)] {
        let mut l = Ledger::default();
        assert!(!l.start(off, n));
        l.cut(Q, F, 1);
        assert_ne!(l.outcome(Q, F, PIX), "same_bits");
    }
}

#[test]
fn overlapping_writes_after_cut_or_replayed_execution_fail_closed() {
    for path in 0..4 {
        let mut l = Ledger::default();
        assert!(l.start(0, 16));
        match path {
            0 => {
                l.cut(Q, F, 1);
                l.finish(Some(PIX));
            }
            1 => {
                l.finish(Some(PIX));
                l.cut(Q, F, 1);
                assert!(!l.start(4, 2));
            }
            2 => {
                l.finish(Some(PIX));
                l.cut(Q, F, 1);
                l.cut(Q, F, 1);
            }
            _ => {
                l.finish(Some(PIX));
                l.cut(Q, F, 2);
            }
        }
        assert_ne!(l.outcome(Q, F, PIX), "same_bits");
    }
}

#[test]
fn repeated_fallback_or_unobserved_writes_are_not_positive() {
    for path in 0..3 {
        let mut l = Ledger::default();
        if path < 2 {
            assert!(l.start(0, 8));
            l.finish((path == 1).then_some(PIX));
        }
        if path == 1 {
            assert!(!l.start(0, 8));
        }
        l.cut(Q, F, 1);
        assert_ne!(l.outcome(Q, F, PIX), "same_bits");
    }
}

#[test]
fn unrelated_bytes_do_not_pollute_the_sample() {
    let mut l = Ledger::default();
    assert!(!l.start(8, 16));
    assert!(!l.start(0, 0));
    assert!(l.start(0, 8));
    l.finish(Some(PIX));
    l.cut(Q, F, 1);
    assert!(!l.start(usize::MAX, 9));
    assert_eq!(l.outcome(Q, F, PIX), "same_bits");
}

#[test]
fn original_transfer_payload_is_forwarded_once_even_on_guarded_fallback() {
    for success in [true, false] {
        let mut src = [0u8; 31];
        for (i, b) in src.iter_mut().enumerate() {
            *b = (3 * i + 5) as u8;
        }
        let mut reads = 0;
        let mut writes = 0;
        let mut dst = [0xcc; 31];
        let observation = via_private(
            src.len(),
            |work| {
                reads += 1;
                work.copy_from_slice(&src);
                success
            },
            |work| {
                writes += 1;
                dst.copy_from_slice(work);
            },
        )
        .unwrap();
        assert_eq!((reads, writes, dst), (1, 1, src));
        let pair = [
            u32::from_le_bytes(src[..4].try_into().unwrap()),
            u32::from_le_bytes(src[4..8].try_into().unwrap()),
        ];
        assert_eq!(observation, success.then_some(pair));
    }
}
