//! Join rules for an independently committed image and its successor's real camera pair.
type Stamp=(u64,u64,u64); // viewport, epoch, sequence
pub(crate) fn contiguous(anchor:Stamp,previous:Stamp,current:Stamp,older_image:u64,newer_image:u64)->bool{
    anchor==previous && previous.0!=0 && previous.1!=0 && older_image!=0 &&
        (previous.0,previous.1)==(current.0,current.1) && (previous.2,current.2)==(older_image,newer_image)
        && previous.2.checked_add(1)==Some(current.2)
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]fn r14n_previous_image_is_one_commit_not_three_frame_history(){
    let old=(7,77,90);let now=(7,77,91);
    assert!(contiguous(old,old,now,90,91));
    assert!(!contiguous((8,77,90),old,now,90,91));
    assert!(!contiguous((7,76,90),old,now,90,91));
    assert!(!contiguous(old,old,now,89,91));
    assert!(!contiguous(old,old,(7,77,92),90,92));
    assert!(!contiguous((7,77,u64::MAX),(7,77,u64::MAX),(7,77,0),u64::MAX,0));
 }
}
