//! Historical selected-motion evidence only: no world, optics, exposure, or runtime route.
use super::*;
use std::sync::atomic::AtomicUsize;

const MAX:usize=32;
const INVALID:usize=usize::MAX;
pub(super) struct PendingMotion {
    pub(super) path:cal::Path,
    pub(super) rows:Vec<(Reference,cal::Observation)>,
    #[cfg(test)]
    report:cal::FitReport,
    revision:usize,
    _queue:ID3D12CommandQueue,
}
pub(super) struct MotionBank {
    pub(super) rows:Mutex<Vec<SavedFieldControl>>,
    revision:AtomicUsize, processed:AtomicUsize,
    // Serializes only bounded CPU work, always outside the frame/measurement book.
    work:Mutex<()>, pending:Mutex<Option<PendingMotion>>,
    #[cfg(test)] fits:AtomicUsize,
}
impl MotionBank {
    pub(super) const fn new()->Self{Self{rows:Mutex::new(Vec::new()),revision:AtomicUsize::new(0),
        processed:AtomicUsize::new(0),work:Mutex::new(()),pending:Mutex::new(None),
        #[cfg(test)] fits:AtomicUsize::new(0)}}
    // Exactly repeated notifications are harmless. Contradictory ownership or
    // additional eligible data beyond capacity cannot leave an older fit current.
    pub(super) fn retain(&self,row:SavedFieldControl)->Option<()>{
        let mut bank=self.rows.lock().ok()?;
        if self.revision.load(Ordering::Acquire)==INVALID{return None}
        let stamp=row.r.pair().stamps().1;
        if let Some(old)=bank.iter().find(|v|v.r.pair().stamps().1==stamp){
            if !same_row(old,&row){self.revision.store(INVALID,Ordering::Release)}
            return None
        }
        if bank.len()>=MAX{self.revision.store(INVALID,Ordering::Release);return None}
        bank.push(row);self.revision.store(bank.len(),Ordering::Release);Some(())
    }
    // Called after a physical image/object worker or real Present callback releases
    // FRAMES. Completion order does not choose the fit: take all in-scope measured
    // controls, including contradictory ones, from the append-only revision.
    pub(super) fn after_frame_unlock(&self){
        if self.processed.load(Ordering::Acquire)==self.revision.load(Ordering::Acquire){return}
        let Ok(_serial)=self.work.lock()else{return};
        loop{
            let (revision,path,anchor,queue,retained)={
                let Ok(bank)=self.rows.lock()else{return};
                let revision=self.revision.load(Ordering::Acquire);
                if revision==self.processed.load(Ordering::Acquire){return}
                if revision==INVALID {if let Ok(mut p)=self.pending.lock(){*p=None};self.processed.store(INVALID,Ordering::Release);return}
                let Some(row)=bank.last()else{return};
                let mut rows=Vec::new();
                let writer=crate::pipeline::host::SELECTED_MOTION_BLAKE3;
                let a=row.r.pair();
                let path=row.path.filter(|p|p.valid()&&p.writer==writer&&p.viewport==a.stamps().1.viewport&&p.site==a.scope().0&&
                    p.output==[3840,2160]&&p.site.extent==[2560,1440]&&p.field==cal::FieldContract::NativeSelectedPixels{selection_proof:writer});
                if gather_banked(&bank,row.r,path,writer,&mut rows).is_err(){return}
                (revision,path,row.r,row.queue.clone(),rows)
            };
            let a=anchor.pair();let (site,_,_,_)=a.scope();let (_,stamp)=a.stamps();
            let field=cal::FieldContract::NativeSelectedPixels{selection_proof:crate::pipeline::host::SELECTED_MOTION_BLAKE3};
            let observations:Vec<_>=retained.iter().map(|(_,o)|o.clone()).collect();
            let mut controls=[[0usize;2];2];let mut samples=[[0usize;2];2];
            for x in &observations{let i=usize::from(x.split==cal::Clip::Holdout);let j=usize::from(x.control==cal::Control::MovingObjectFixedCamera);
                controls[i][j]+=1;samples[i][j]+=x.points.len();}
            #[cfg(test)] self.fits.fetch_add(1,Ordering::Relaxed);
            let numeric=cal::fit_geometry(site,stamp.viewport,field,&observations);
            // Never make an old fit visible after an overlapping writer. Locks have
            // one order: rows -> pending; all copies here are scalar or a strong queue.
            let Ok(_bank)=self.rows.lock()else{return};
            if self.revision.load(Ordering::Acquire)!=revision{continue}
            let Ok(mut slot)=self.pending.lock()else{return};
            *slot=match numeric{
              Ok(report)=>{
                tracing::info!(target:"victory_gpu::native_taa",frame=stamp.sequence,?controls,?samples,
                    scale=?report.scale,jittered=report.jittered,holdout_rms_px=report.holdout_rms_px,runner_up_rms_px=report.runner_up_rms_px,
                    bound_path=path.is_some(),revision,"NTSELECT_GEOMETRY_FIT measured units; not a profile or SDK evaluation");
                path.filter(|_|retained.iter().any(|(r,_)|r.pair()==a)).map(|path|PendingMotion{
                    revision,path,rows:retained,
                    #[cfg(test)] report,
                    _queue:queue,
                })
              },
              Err(reason)=>{
                tracing::info!(target:"victory_gpu::native_taa",frame=stamp.sequence,?controls,?samples,reason,revision,
                    "NTSELECT_GEOMETRY_FIT not ready; native rendering unchanged");None
              },
            };
            self.processed.store(revision,Ordering::Release);
            return
        }
    }
    // Only the final, independently authenticated qualifier can consume these
    // historical observations. Hold the bank stable through its one-time re-fit.
    pub(super) fn with_current<T>(&self,anchor:Reference,apply:impl FnOnce(&PendingMotion,&[SavedFieldControl])->Result<T,&'static str>)->Result<T,&'static str>{
        let bank=self.rows.lock().map_err(|_|"motion bank unavailable")?;
        let revision=self.revision.load(Ordering::Acquire);
        let pending=self.pending.lock().map_err(|_|"pending motion unavailable")?;
        let p=pending.as_ref().filter(|p|revision!=INVALID&&p.revision==revision &&
            p.rows.iter().any(|(r,_)|r.pair()==anchor.pair())).ok_or("no current scope-matched motion component")?;
        apply(p,&bank)
    }
}
fn same_row(a:&SavedFieldControl,b:&SavedFieldControl)->bool{
    a.r.pair()==b.r.pair() && a.path==b.path && a.queue==b.queue && a.writer==b.writer && a.goal==b.goal &&
    // Completion may advance on a repeated observation. Both must have actually retired.
    a.goal!=0&&a.done!=u64::MAX&&b.done!=u64::MAX&&a.done>=a.goal&&b.done>=b.goal&&
    a.sampling==b.sampling && a.trace==b.trace && a.split==b.split && a.kind==b.kind && a.layout==b.layout &&
    a.points.len()==b.points.len() && a.points.iter().zip(&b.points).all(|(a,b)|
        a.raw_rg.map(f32::to_bits)==b.raw_rg.map(f32::to_bits)&&a.current_unjittered==b.current_unjittered&&a.previous_unjittered==b.previous_unjittered)
}

#[cfg(test)]
mod tests{
 use super::*;
 use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_12_0,Dxgi::{IDXGIAdapter1,DXGI_ADAPTER_FLAG_SOFTWARE}};
 // Isolate this test's global renderer books in one process. It never asks the default device
 // selector for an adapter. Software queue/fence are real; calibration observations are fixtures.
 #[test]
 #[ignore="run in a fresh process with explicit DXGI software adapter"]
 fn r14ad_real_collector_callback_fits_and_retains_motion_only(){
   let a=crate::host::warp_adapter().expect("Microsoft WARP required; no hardware fallback");
   assert_ne!(unsafe{a.cast::<IDXGIAdapter1>().unwrap().GetDesc1().unwrap()}.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32,0);
   let mut device:Option<ID3D12Device>=None;unsafe{D3D12CreateDevice(&a,D3D_FEATURE_LEVEL_12_0,&mut device)}.unwrap();
   let d=device.unwrap();
   let q:ID3D12CommandQueue=unsafe{d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC{Type:D3D12_COMMAND_LIST_TYPE_DIRECT,..Default::default()})}.unwrap();
   let fence:ID3D12Fence=unsafe{d.CreateFence(0,D3D12_FENCE_FLAG_NONE)}.unwrap();
   let id=q.cast::<IUnknown>().unwrap().as_raw() as usize;
   let (path,rows)=cal::r14ad_test_motion_observations(id);
   let build=|o:&cal::Observation,path:Option<cal::Path>,i:usize|{
     let goal=100+i as u64;
     unsafe{q.Signal(&fence,goal).unwrap();fence.SetEventOnCompletion(goal,windows::Win32::Foundation::HANDLE::default()).unwrap();}
     let done=unsafe{fence.GetCompletedValue()};assert!(done>=goal&&done!=u64::MAX);
     SavedFieldControl{path,r:Reference(o.pair),queue:q.clone(),writer:crate::pipeline::host::SELECTED_MOTION_BLAKE3,
       goal,done,sampling:o.sampling_px,trace:o.independent_trace,split:o.split,points:o.points.clone(),kind:o.control,layout:None}
   };
   let bank=&FIELD_CONTROLS;assert_eq!(bank.revision.load(Ordering::Acquire),0);
   for(i,o)in rows.iter().enumerate(){
     bank.retain(build(o,Some(path),i)).expect("new control");
     assert!(bank.with_current(Reference(o.pair),|_,_|Ok(())).is_err());
     // Actual collector callback used by original submission/optical delivery;
     // do not call after_frame_unlock or fit_geometry directly here.
     super::super::access(o.pair.stamps().1.sequence,true,|_|{});
     assert_eq!(bank.fits.load(Ordering::Acquire),i+1);
     if i<3{assert!(bank.with_current(Reference(o.pair),|_,_|Ok(())).is_err())}
   }
   let anchor=Reference(rows[3].pair);
   let (frames,points)=bank.with_current(anchor,|p,_|{
     assert_eq!(p.path,path);assert_eq!(p.rows.len(),4);assert_eq!(p.report.holdout_rms_px,0.);
     Ok((p.report.frames,p.report.points))
   }).unwrap();assert_eq!(frames,[2,2]);assert_eq!(points,[8,8]);
   assert!(!super::super::super::stage_path(anchor.pair().stamps().1,Some(path.site.taa)));
   println!("actual callback reached fitter {} times; bound retained train/holdout={frames:?}, points={points:?}; services inactive",bank.fits.load(Ordering::Acquire));
   // A conflicting notification cannot leave the previously positive component current;
   // checking immediately before any further callback matters for the race.
   let mut conflict=build(&rows[3],Some(path),4);conflict.points[0].raw_rg[0]+=12.;
   assert!(bank.retain(conflict).is_none());assert!(bank.with_current(anchor,|_,_|Ok(())).is_err());
   super::super::access(95,true,|_|{});assert!(bank.pending.lock().unwrap().is_none());
   for mode in 0..3{
     let local=MotionBank::new();
     for(i,o)in rows.iter().enumerate(){
       let observed=match mode{0=>None,1 if i==2=>Some(cal::Path{variant:[78;32],..path}),_=>Some(path)};
       let mut row=build(o,observed,5+4*mode+i);
       if mode==2 && i==2{row.done=row.goal-1;}
       local.retain(row).unwrap();local.after_frame_unlock();
     }
     assert!(local.with_current(anchor,|_,_|Ok(())).is_err(),"unbound / mixed path / not retired");
   }
 }
}
