//! The game's RG16F input and the private RG32F output have different producers.
//! This check joins *input* ownership only. The actual selected dispatch has its
//! own receipt, checked before recording any Streamline evaluation.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(super) struct SourceId {pub(super) owner:usize,pub(super) serial:u64}
impl SourceId {
    pub(super) fn matches_issue(self,issued:Self,recording:u64,generation:u64,base:u32,slot:u32)->bool {
        self==issued && self.owner!=0 && self.serial!=0 && recording!=0 && generation!=0 &&
            base.checked_add(80/8)==Some(slot)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn r14p_authored_motion_survives_dynamic_descriptor_relocation_not_resource_replacement() {
        let at = SourceId { owner: 17, serial: 42 };
        assert!(at.matches_issue(at, 33, 7, 110, 120));
        for other in [SourceId{owner:99,..at},SourceId{serial:43,..at}] {
            assert!(!at.matches_issue(other,33,7,110,120));
        }
        // Native T133 is table1 +80 dwords: ten 32-byte heap slots after the rebuilt base.
        assert!(!at.matches_issue(at,33,7,110,119));
        assert!(!at.matches_issue(at,0,7,110,120));
        assert!(!at.matches_issue(at,33,0,110,120));
        assert!(!at.matches_issue(at,33,7,u32::MAX-3,6));
    }
}
