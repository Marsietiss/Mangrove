//! Per-process evidence only. No waits, signals or submission from this module.
use std::sync::{LazyLock, Mutex, OnceLock};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue,ID3D12Fence,D3D12_COMMAND_LIST_TYPE_DIRECT};
use super::super::native_sr::RecordedOutput;

const MAX_PENDING:usize=32;
pub(super) struct Signal {
    pub(super) timeline: ID3D12Fence,
    pub(super) value:u64, pub(super) sequence:u64,
    pub(super) framegen:Option<crate::streamline::SeriesXFrame>,
    eval:u64, warned:bool, quality:bool,
    render_extent:[u32;2], output_extent:[u32;2],
}
impl Signal {
    pub(super) fn new(f:&ID3D12Fence,value:u64,out:&RecordedOutput)->Self {
        Self { timeline:f.clone(), value, sequence:out.sequence, framegen:out.framegen.clone(), eval:out.evaluation_id, render_extent:out.render_extent, output_extent:out.output_extent, warned:out.over_budget, quality:out.actual_mode==super::super::plan::Mode::Quality.sl_mode() }
    }
}
#[derive(Clone,Copy)]
pub(crate) struct Frame {
    pub(crate) frame:u64, pub(crate) eval:u64, pub(crate) protected:u64, pub(crate) copy:u64,
    pub(crate) render_extent:[u32;2], pub(crate) output_extent:[u32;2],
    order:u64,
}
struct Pending { fence:ID3D12Fence, row:Frame }
#[derive(Clone,Copy,Default)]
pub(crate) struct Snapshot {
    pub(crate) completed:u64, pub(crate) pending:usize, pub(crate) untracked:u64,
    pub(crate) removed:u64, pub(crate) warnings:u64, pub(crate) last:Option<Frame>,
}
#[derive(Default)]
struct Book { serial:u64, snap:Snapshot, pending:Vec<Pending> }
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(||Mutex::new(Book::default()));
impl Book {
    fn confirm(&mut self,row:Frame) {
        self.snap.completed=self.snap.completed.saturating_add(1);
        if self.snap.last.is_none_or(|p|row.order>p.order){self.snap.last=Some(row);}
    }
    fn harvest(&mut self, fence:&ID3D12Fence, done:u64) {
        let mut i=0;
        while i<self.pending.len() {
            let p=&self.pending[i];
            if &p.fence!=fence || (done!=u64::MAX && done<p.row.copy){i+=1;continue}
            let row=self.pending.swap_remove(i).row;
            if done==u64::MAX {self.snap.removed=self.snap.removed.saturating_add(1);}
            else {self.confirm(row);}
        }
    }
}
// Called ONLY after the parent consumed the same-frame camera+HUD/original-zero
// receipt, joined the same protected submission/source, and observed S_OK.
pub(super) fn accepted(frame:u64,q:&ID3D12CommandQueue,signal:&Signal,copy_fence:&ID3D12Fence,copy:u64) {
    let other_fg = !crate::streamline::series_x_fg_ready() &&
        (crate::streamline::framegen_live() || crate::streamline::framegen_wanted()!=0 || crate::streamline::shown_per_frame()!=1);
    if other_fg || !signal.quality || signal.sequence!=frame || signal.eval==0 || signal.value==0 || copy<=signal.value ||
        copy==u64::MAX || &signal.timeline!=copy_fence || unsafe {q.GetDesc()}.Type!=D3D12_COMMAND_LIST_TYPE_DIRECT {return;}
    let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
    let done=unsafe{copy_fence.GetCompletedValue()};
    b.harvest(copy_fence,done);
    if done==u64::MAX {b.snap.removed=b.snap.removed.saturating_add(1);return}
    if signal.warned {b.snap.warnings=b.snap.warnings.saturating_add(1);return}
    b.serial=b.serial.saturating_add(1);
    let row=Frame{frame,eval:signal.eval,protected:signal.value,copy,render_extent:signal.render_extent,output_extent:signal.output_extent,order:b.serial};
    if done>=copy { b.confirm(row); }
    else if b.pending.len()<MAX_PENDING {b.pending.push(Pending{fence:copy_fence.clone(),row});}
    else {b.snap.untracked=b.snap.untracked.saturating_add(1);}
}
pub(crate) fn snapshot()->Snapshot {
    if !super::requested(){return Snapshot::default();}
    let mut b=BOOK.lock().unwrap_or_else(|e|e.into_inner());
    // One poll per unique retained fence (normally one; always <=32), no GPU wait.
    let mut fences:Vec<ID3D12Fence>=Vec::new();
    for p in &b.pending {if !fences.contains(&p.fence){fences.push(p.fence.clone());}}
    for f in fences {let done=unsafe{f.GetCompletedValue()}; b.harvest(&f,done);}
    let mut s=b.snap;s.pending=b.pending.len();s
}
pub(crate) fn session()->Option<String> {
    static ID:OnceLock<Option<String>>=OnceLock::new();
    ID.get_or_init(||{
        let (mut c,mut x,mut k,mut u)=(FILETIME::default(),FILETIME::default(),FILETIME::default(),FILETIME::default());
        unsafe {GetProcessTimes(GetCurrentProcess(),&mut c,&mut x,&mut k,&mut u)}.ok()?;
        let ticks=(u64::from(c.dwHighDateTime)<<32)|u64::from(c.dwLowDateTime);
        (ticks!=0).then(||format!("{}:{ticks}",std::process::id()))
    }).clone()
}

#[cfg(test)]
mod strict_extent_regression {
    use super::*;
    #[test]
    fn late_completion_keeps_extents_with_the_selected_evaluation() {
        // Only Book's already-confirmed-row selection, not a mocked GPU/Present gate.
        let mut b=Book::default();
        let older=Frame{frame:50,eval:9,protected:28,copy:29,order:1,render_extent:[101,57],output_extent:[151,89]};
        let newer=Frame{frame:51,eval:10,protected:30,copy:31,order:2,render_extent:[120,64],output_extent:[205,111]};
        b.confirm(newer); b.confirm(older);
        assert_eq!(b.snap.completed,2);
        let last=b.snap.last.unwrap();
        assert_eq!((last.frame,last.eval,last.render_extent,last.output_extent),
                   (newer.frame,newer.eval,newer.render_extent,newer.output_extent));
    }
}
