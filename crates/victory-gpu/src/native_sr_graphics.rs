//! Called *instead of* State::draw by the owner of a strict native SR frame.
//! CPU recording order is not GPU order. Strong references in the receipt allow
//! the submission owner to verify identity and order without using a "latest" image.
use super::{HostList, State, native_sr_finish::FinishPass};
use crate::streamline::native_sr::surfaces::PrimarySurfaces;
use windows::Win32::Graphics::Direct3D12::{ID3D12GraphicsCommandList, ID3D12Resource, D3D12_COMMAND_LIST_TYPE_DIRECT};
use windows::core::Interface;

#[path="native_sr_graphics_first.rs"] pub(crate) mod first;

pub(crate) enum GraphicsStage<'a> {
    Tone,
    SpatialReplacement { pass: &'a FinishPass, expected_pre_hud: &'a ID3D12Resource },
}
pub(crate) struct AdmittedGraphics<'a> {
    pub sequence: u64,
    pub list: &'a HostList,
    pub recording: u64,
    pub surfaces: &'a PrimarySurfaces,
    pub stage: GraphicsStage<'a>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Issued { Tone, Finish }
#[must_use]
pub(crate) struct GraphicsReceipt {
    pub sequence: u64,
    pub list: ID3D12GraphicsCommandList,
    pub recording: u64,
    pub issued: Issued,
    prospect:Option<first::Site>,
    pub native_scene:Option<ID3D12Resource>,
    pub source: ID3D12Resource,
    pub dest: ID3D12Resource,
}
impl GraphicsReceipt {
    /// An identity check only, NOT ordering, fence completion or presentation.
    pub(crate) fn same_chain(tone: &Self, finish: &Self, sr: &crate::streamline::native_sr::RecordedOutput) -> bool {
        let joined=sr.sequence == tone.sequence && tone.sequence == finish.sequence
            && tone.issued == Issued::Tone && finish.issued == Issued::Finish
            && sr.output == tone.source && tone.dest == finish.source
            && tone.source != finish.dest && finish.source != finish.dest;
        if joined{first::joined(tone,finish)}
        joined
    }
}
impl State {
    pub(crate) fn draw_strict_native_graphics(&mut self, list: &HostList, args: [u32; 4],
        a: AdmittedGraphics<'_>) -> Result<GraphicsReceipt, String> {
        if !std::ptr::eq(a.list, list) || a.recording != self.recording || (a.recording == 0 && !crate::streamline::strict_router::provisional())
            || !a.surfaces.belongs_to(a.sequence)
            || unsafe { list.list.GetType() } != D3D12_COMMAND_LIST_TYPE_DIRECT {
            return Err("strict graphics: wrong recording, primary frame, or list type".into());
        }
        let pipeline = crate::pipeline::host_pipeline(self.pipeline as crate::object::This).ok_or("no prepared title graphics pipeline")?;
        let [vs, ps] = pipeline.stages.as_slice() else {return Err("expected one primary VS/PS".into())};
        let mut native_scene=None;
        let (issued, source, dest) = match a.stage {
            GraphicsStage::Tone => {
                if args != [3,1,3,0] || vs.shader.hash != "7affbd5bbaa830f3" || ps.shader.hash != "6318f669e4f17d65" {
                    return Err("not the identified main scene tone draw".into());
                }
                self.window = None;
                if !self.prepare(list,false) {return Err("strict graphics: cannot prepare the original tone state".into())}
                if self.recording==0 || (a.recording!=0 && a.recording!=self.recording) {return Err("no exact recording after tone descriptor preparation".into())}
                native_scene=match self.bound_table_view(false,(1,304)){
                    Some(super::View::Shader(r,Some(d))) if d[0]==10 && d[1]==4 => crate::resource::made_copy(r as crate::object::This).map(|x|x.texture.clone()),
                    _=>None
                };
                if native_scene.is_none(){return Err("aux: no original tone scene identity".into())}
                use crate::streamline::strict_router::director::staged as ds;
                ds::write(a.sequence,list,ds::Way::Native,ds::Op::Tone);
                let out = self.record_prepared_sr_tone(list, a.sequence, a.surfaces,args)?;
                if out.0 != a.surfaces.packed {return Err("tone wrote a different packed target".into())}
                (Issued::Tone, a.surfaces.hdr.clone(), out.0)
            }
            GraphicsStage::SpatialReplacement{pass, expected_pre_hud} => {
                if args != [3,1,0,0] || vs.shader.hash != "0309a446e1a48352" || ps.shader.hash != "4f4ec7b16673362f" {
                    return Err("not the identified main spatial draw".into());
                }
                // record_sr_finish performs its own original preparation, retaining
                // the correct late-filled dither CB. No original spatial draw issued.
                self.record_sr_finish(list,a.sequence,a.surfaces,expected_pre_hud,pass,args)?;
                (Issued::Finish, a.surfaces.packed.clone(), expected_pre_hud.clone())
            }
        };
        Ok(GraphicsReceipt {sequence:a.sequence,recording:self.recording,list:list.list.clone(),issued,source,dest,native_scene,prospect:first::capture(a.sequence,pipeline)})
    }
}
