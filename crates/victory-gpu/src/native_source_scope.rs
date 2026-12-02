//! A fullscreen source can be staged speculatively; only a matching true
//! previous Present on the original queue authorizes the late submit check.

#[derive(Clone,Copy)]
pub(super) struct Stamp {pub seq:u64,pub viewport:u64,pub epoch:u64}
impl Stamp{
    fn live(self)->bool{self.seq!=0&&self.viewport!=0&&self.epoch!=0}
    fn same_view(self,b:Self)->bool{self.live()&&b.live()&&self.viewport==b.viewport&&self.epoch==b.epoch}
}
struct Seen<P,Q>{at:Stamp,path:P,queue:Q,native:bool,ready:bool}
pub(super) struct Scope<P,Q>{watermark:u64,last:Option<Seen<P,Q>>}
impl<P,Q> Default for Scope<P,Q>{fn default()->Self{Self::new()}}
impl<P,Q> Scope<P,Q>{pub(super) const fn new()->Self{Self{watermark:0,last:None}}}
impl<P:Copy+Eq,Q:Eq> Scope<P,Q>{
    // Only an actual monotonic display callback can update eligibility. Two
    // matching native presents warm up; accepted SR may continue, not seed.
    pub(super) fn present(&mut self,at:Stamp,result:Option<(P,Q)>,native:bool){
        if at.seq<=self.watermark{return}
        self.watermark=at.seq;
        let prev=self.last.take();
        let Some((path,queue))=result.filter(|_|at.live())else{return};
        let ready=prev.is_some_and(|p|p.at.same_view(at)&&p.at.seq.checked_add(1)==Some(at.seq)
            &&p.path==path&&p.queue==queue&&(p.ready||(p.native&&native)));
        self.last=Some(Seen{at,path,queue,native,ready});
    }
    pub(super) fn prospect(&self,now:Stamp)->Option<P>{
        let p=self.last.as_ref()?;
        (p.ready&&p.at.same_view(now)&&matches!(now.seq.checked_sub(p.at.seq),Some(1|2))).then_some(p.path)
    }
    pub(super) fn submit(&self,now:Stamp,path:P,q:&Q)->bool{
        self.last.as_ref().is_some_and(|p|p.ready&&p.at.same_view(now)&&p.at.seq.checked_add(1)==Some(now.seq)&&p.path==path&&p.queue==*q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type S = Scope<u32,u32>;
    fn at(seq:u64)->Stamp { Stamp{seq,viewport:7,epoch:8} }

    #[test]
    fn late_driver_waits_for_actual_predecessor_not_the_forecast() {
        let mut s=S::default();
        s.present(at(10),Some((17,9)),true);
        assert_eq!(s.prospect(at(12)),None);
        s.present(at(11),Some((17,9)),true);
        assert_eq!(s.prospect(at(13)),Some(17));
        assert!(!s.submit(at(13),17,&9));
        assert!(!s.submit(at(12),17,&8));
        assert!(s.submit(at(12),17,&9));
        s.present(at(12),Some((17,9)),false);
        assert!(s.submit(at(13),17,&9));
        s.present(at(10),Some((21,9)),true); // a late callback cannot re-seed
        assert!(s.submit(at(13),17,&9));
    }

    #[test]
    fn scene_reset_missing_path_and_queue_change_require_two_native_presents() {
        let mut s=S::default();
        s.present(at(20),Some((17,9)),true);
        s.present(at(21),Some((17,9)),true);
        assert!(s.submit(at(22),17,&9));
        assert!(!s.submit(Stamp{epoch:10,..at(22)},17,&9));
        assert_eq!(s.prospect(Stamp{viewport:8,..at(22)}),None);
        s.present(at(22),None,true);
        assert_eq!(s.prospect(at(23)),None);
        s.present(at(23),Some((17,9)),true);
        s.present(at(24),Some((21,10)),false);
        assert!(!s.submit(at(25),21,&10));
        s.present(at(25),Some((21,10)),true);
        assert!(!s.submit(at(26),21,&10));
        s.present(at(26),Some((21,10)),true);
        assert!(s.submit(at(27),21,&10));
    }
}
