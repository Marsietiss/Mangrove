//! One immutable main-image route per title frame, not per renderer session.
#[derive(Clone)] pub(super) enum FrameRoute<T>{Reference,Strict(T)}
pub(super) fn lock_reference<T>(route:&mut Option<FrameRoute<T>>)->bool{
    match route {Some(FrameRoute::Strict(_))=>false,Some(FrameRoute::Reference)=>true,
        None=>{*route=Some(FrameRoute::Reference);true}}
}
pub(super) fn can_open(frame:u64,last_display:u64)->bool{frame!=0 && frame>last_display}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn strict_route_next_frame_can_be_native_but_same_frame_cannot(){
        let mut rendered=Some(FrameRoute::Strict(42u8));
        assert!(!lock_reference(&mut rendered));assert!(matches!(rendered,Some(FrameRoute::Strict(42))));
        let mut unserved:Option<FrameRoute<u8>>=None;
        assert!(lock_reference(&mut unserved));assert!(lock_reference(&mut unserved));
        assert!(matches!(unserved,Some(FrameRoute::Reference)));
    }
    #[test]fn strict_route_never_reopens_presented_sequence(){
        assert!(!can_open(0,0));assert!(!can_open(46,47));assert!(!can_open(47,47));
        assert!(can_open(48,47));
    }
}
