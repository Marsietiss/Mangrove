//! Veto only. No write to SDK inputs or title memory. Bounded CPU records with retained COM
//! owners. Descriptors are not dereferenced after release; prior output is a bind, not proof
//! of a shader store. Absence of this explicitly limited observation cannot authorize strict.
use super::*;
use crate::streamline::strict_router::director::staged;
#[path = "native_scene_history_window.rs"]
mod window;
use window::{Finding, Op, Point, Window};
const MAX_LISTS: usize = 256;
const MAX_RECORDS: usize = 64;
fn on() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        super::on() && std::env::var("VICTORY_NATIVE_SR_HISTORY_VETO").as_deref() == Ok("1")
    })
}
victory_core::launch_var!("VICTORY_NATIVE_SR_HISTORY_VETO", "0", "History writes vetoed on bounded CPU records (1; off: none; with the lineage trace)");
struct Anchor {
    point: Point<ID3D12Resource>,
    rows: [Row; 4],
    ticket: Option<Arc<staged::Ticket>>,
}
impl Anchor {
    fn live(&self) -> bool {
        !DONE.load(Acquire) && self.rows.iter().all(|r| r.guard.load(Acquire))
    }
}
#[expect(clippy::large_enum_variant, reason = "Bounded diagnostic list stores its anchor inline without one allocation per record")]
enum Event {
    Edit(ID3D12Resource, Op),
    Mark(Anchor),
}
type Rec = window::Rec<ID3D12CommandList, Event>;
#[derive(Default)]
struct Book3 {
    lists: HashMap<usize, Rec>,
    past: Window<ID3D12Resource, ID3D12CommandQueue>,
    invalid: bool,
}
static S: LazyLock<Mutex<Book3>> = LazyLock::new(Default::default);
fn stop(b: &mut Book3) {
    b.invalid = true;
    b.lists.clear();
    b.past = Default::default()
}
fn append(l: &HostList, e: Event) {
    let Ok(list) = l.list.cast::<ID3D12CommandList>() else {
        return;
    };
    let id = list.as_raw() as usize;
    let generation = l.sr_choice_id();
    let Ok(mut b) = S.lock() else { return };
    if b.invalid {
        return;
    }
    if b.lists.len() >= MAX_LISTS && !b.lists.contains_key(&id) {
        stop(&mut b);
        return;
    }
    let r = b
        .lists
        .entry(id)
        .or_insert_with(|| Rec::new(list.clone(), generation));
    if r.push(&list, generation, e, MAX_RECORDS).is_err() {
        stop(&mut b)
    }
}
fn format(r: &ID3D12Resource) -> Option<i32> {
    let d = unsafe { r.GetDesc() };
    (d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.DepthOrArraySize == 1
        && d.MipLevels == 1
        && d.Width == 2560
        && d.Height == 1440
        && d.SampleDesc.Count == 1
        && d.SampleDesc.Quality == 0
        && matches!(d.Format.0, 10 | 61))
    .then_some(d.Format.0)
}
pub(crate) fn clear(
    l: &HostList,
    r: &ID3D12Resource,
    v: Option<D3D12_RENDER_TARGET_VIEW_DESC>,
    whole: bool,
) {
    if !on() || frame().is_none() {
        return;
    }
    let Some(f) = format(r) else { return };
    // The CPU RTV is consumed during recording. No GPU-visible descriptor slot is assumed stable.
    let same = v.is_none_or(|v| {
        v.ViewDimension == D3D12_RTV_DIMENSION_TEXTURE2D
            && v.Format.0 == f
            && unsafe {
                v.Anonymous.Texture2D.MipSlice == 0 && v.Anonymous.Texture2D.PlaneSlice == 0
            }
    });
    append(
        l,
        Event::Edit(
            r.clone(),
            if whole && same {
                Op::Clear
            } else {
                Op::Partial
            },
        ),
    )
}
pub(crate) fn copied(l: &HostList, r: &ID3D12Resource, src: &ID3D12Resource) {
    if !on() || frame().is_none() {
        return;
    }
    let Some(f) = format(r) else { return };
    if r != src && format(src) == Some(f) {
        append(l, Event::Edit(r.clone(), Op::Copy))
    }
}
pub(crate) fn anchor(
    s: &State,
    l: &HostList,
    p: &HostPipeline,
    shape: [u32; 3],
    staged_frame: Option<u64>,
) {
    if !on() || shape != [320, 180, 1] || !p.compute {
        return;
    }
    let Some((f, _)) = frame() else { return };
    let [st] = p.stages.as_slice() else { return };
    if st.shader.hash != CS
        || s.history.frame != f
        || s.history.pso != p.pso.as_raw() as usize
        || s.host_pipeline != s.history.pso
        || s.host_roots[1] != p.root.as_raw() as usize
    {
        return;
    }
    let t = st.translated();
    if t.host.dxil.len() != 39568
        || blake3::hash(&t.host.dxil).to_hex().as_str()
            != "7e8c6766ff376821a38ec4a01a54772d316650b437c88b193330085afb32eac7"
    {
        return;
    }
    let ticket = match staged_frame {
        None => None,
        Some(x) if x == f => {
            let Some(t) = staged::get(x) else { return };
            Some(t)
        }
        _ => return,
    };
    let take = |access, off, reg, fmt| {
        let mut it = s.history.rows.iter().filter(|r| {
            r.hash == CS
                && r.access == access
                && r.root == 1
                && r.offset == off
                && r.reg == reg
                && r.epoch == s.recording
                && r.guard.load(Acquire)
                && (r.w, r.h, r.fmt) == (2560, 1440, fmt)
        });
        let r = it.next()?;
        it.next().is_none().then(|| r.clone())
    };
    let (Some(a), Some(b), Some(c), Some(d)) = (
        take("srv", 112, 131, 10),
        take("srv", 24, 135, 61),
        take("uav", 136, 10, 10),
        take("uav", 144, 13, 61),
    ) else {
        return;
    };
    if [&b, &c, &d]
        .iter()
        .any(|r| r.heap != a.heap || r.word != a.word || r.param != a.param)
    {
        return;
    }
    let point = Point {
        frame: f,
        input: [a.owner.clone(), b.owner.clone()],
        output: [c.owner.clone(), d.owner.clone()],
    };
    if point.distinct() {
        append(
            l,
            Event::Mark(Anchor {
                point,
                rows: [a, b, c, d],
                ticket,
            }),
        )
    }
}
pub(crate) fn reset(l: &HostList) {
    if on()
        && let Some(k) = super::super::list_key(l)
        && let Ok(mut b) = S.lock()
    {
        b.lists.remove(&k);
    }
}
pub(crate) fn finish() {
    if on()
        && let Ok(mut b) = S.lock()
    {
        *b = Default::default();
    }
}
// Invoked after the original Execute, while the queue still owns its submit lock. For a
// conditional original, only a sealed native ticket (nonzero native arguments) is a past anchor.
pub(crate) fn sent(q: &ID3D12CommandQueue, lists: &[Option<ID3D12CommandList>]) {
    if !on() || DONE.load(Relaxed) {
        return;
    }
    let Ok(mut b) = S.lock() else { return };
    if b.invalid {
        return;
    }
    let Book3 {
        lists: records,
        past,
        ..
    } = &mut *b;
    for list in lists.iter().flatten() {
        let k = list.as_raw() as usize;
        let Some(r) = records.get_mut(&k) else {
            continue;
        };
        let Ok(events) = r.consume() else {
            stop(&mut b);
            return;
        };
        for e in &events {
            match e {
                Event::Edit(v, op) => past.mutate(q, v, *op),
                Event::Mark(a)
                    if a.live()
                        && a.ticket
                            .as_ref()
                            .is_none_or(|t| t.choice() == Some(staged::Way::Native)) =>
                {
                    past.submitted(q, a.point.clone())
                }
                Event::Mark(_) => *past = Default::default(),
            }
        }
    }
}
// Before any current-batch Execute: replay only the physical prefix ordered BEFORE the
// conditional original temporal command, and never treat that command as submitted here.
pub(crate) fn check(
    q: &ID3D12CommandQueue,
    ls: &[Option<ID3D12CommandList>],
    idx: usize,
    l: &HostList,
    f: u64,
) -> Result<(), &'static str> {
    if !on() {
        return Ok(());
    }
    let unknown = "s3_incomplete_history_window";
    let b = S.lock().map_err(|_| unknown)?;
    if b.invalid || DONE.load(Acquire) {
        return Err(unknown);
    }
    let prefix = ls.get(..=idx).ok_or(unknown)?;
    let id = l.list.cast::<ID3D12CommandList>().map_err(|_| unknown)?;
    if prefix.last().and_then(Option::as_ref) != Some(&id) {
        return Err(unknown);
    }
    let mut w = b.past.clone();
    let mut finding = None;
    for (i, ol) in prefix.iter().enumerate() {
        let list = ol.as_ref().ok_or(unknown)?;
        let Some(r) = b.lists.get(&(list.as_raw() as usize)) else {
            continue;
        };
        if r.sent || ls.iter().flatten().filter(|x| *x == list).count() != 1 {
            return Err(unknown);
        }
        for e in &r.events {
            match e {
                Event::Edit(v, op) => w.mutate(q, v, *op),
                Event::Mark(a) => {
                    if i != idx
                        || a.point.frame != f
                        || r.generation != l.sr_choice_id()
                        || !a.live()
                        || !a.ticket.as_ref().is_some_and(|t| t.choice().is_none())
                        || finding.is_some()
                    {
                        return Err(unknown);
                    }
                    finding = Some(w.check(q, &a.point));
                }
            }
        }
    }
    let found = finding.unwrap_or(Finding::Unknown);
    tracing::info!(target:"victory_gpu::streamline",frame=f,?found,"NTS3_HISTORY before materialization; two previous-input roles, no continuity permit");
    match found {
        Finding::Unknown => Err(unknown),
        Finding::Mutation { .. } => Err("s3_title_history_mutation"),
        Finding::NoObservedMutation => Ok(()),
    }
}
