//! Packs passes for one resource and one mode, retaining their result slots.

const SPANS: usize = 12;
const HEADER: usize = 8;

pub(super) struct Batch {
    pub(super) constants: [u32; HEADER + SPANS * 4],
    pub(super) groups: u32,
}

impl Batch {
    pub(super) fn new(size: u32, mode: u32) -> Self {
        let mut constants = [0; HEADER + SPANS * 4];
        constants[2] = size;
        constants[5] = mode;
        Self { constants, groups: 0 }
    }

    pub(super) fn push(&mut self, first: u32, pieces: u32, skew: u32, at: u32, limit: u32) -> bool {
        let count = self.constants[3] as usize;
        if count == SPANS || self.groups + pieces > limit || (count != 0 && self.constants[1] != skew) {
            return false;
        }
        // Compare-only ranges may read the same hash. A range that writes
        // hashes must keep a separate dispatch from any overlapping range.
        let end = HEADER + count * 4;
        if self.constants[5] != 1 {
            let mut start = 0;
            for span in self.constants[HEADER..end].chunks_exact(4) {
                let past = span[0] + span[1] - start;
                if first < past && span[0] < first + pieces {
                    return false;
                }
                start = span[1];
            }
        }
        self.groups += pieces;
        self.constants[1] = skew;
        self.constants[3] += 1;
        self.constants[end..end + 4].copy_from_slice(&[first, self.groups, at * 4, 0]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(batch: &Batch) -> Vec<(u32, u32)> {
        let count = batch.constants[3] as usize;
        let mut start = 0;
        let mut slots = Vec::new();
        for span in batch.constants[HEADER..HEADER + count * 4].chunks_exact(4) {
            slots.extend((0..span[1] - start).map(|offset| (span[0] + offset, span[2] + 4 * offset)));
            start = span[1];
        }
        assert_eq!(start, batch.groups);
        slots
    }

    #[test]
    fn disjoint_ranges_keep_exact_pieces_and_result_slots() {
        let mut batch = Batch::new(1 << 20, 2);
        assert!(batch.push(7, 2, 36, 123, 65535));
        assert!(batch.push(11, 1, 36, 789, 65535));
        assert!(batch.push(2, 2, 36, 125, 65535));
        assert_eq!(mapping(&batch), [(7, 492), (8, 496), (11, 3156), (2, 500), (3, 504)]);
        assert_eq!(&batch.constants[..6], &[0, 36, 1 << 20, 3, 0, 2]);
    }

    #[test]
    fn a_batch_cannot_overlap_hash_writes_or_exceed_a_dispatch_limit() {
        for mode in [0, 1, 2] {
            let mut batch = Batch::new(1 << 20, mode);
            assert!(batch.push(9, 3, 36, 0, 8));
            assert_eq!(batch.push(10, 1, 36, 3, 8), mode == 1);
            assert!(!batch.push(12, 5, 35, 4, 8));
            assert!(!batch.push(12, 6, 36, 4, 8));
        }

        let mut batch = Batch::new(1 << 20, 2);
        for i in 0..SPANS as u32 {
            assert!(batch.push(i, 1, 0, i, 65535));
        }
        assert!(!batch.push(SPANS as u32, 1, 0, SPANS as u32, 65535));
        assert_eq!(batch.groups, SPANS as u32);
    }
}
