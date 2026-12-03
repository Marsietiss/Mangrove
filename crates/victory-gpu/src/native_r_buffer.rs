//! Opt-in independent R buffer discrimination. No shader/cache/SDK mutations.
use super::*;
use windows::{core::Interface,Win32::Graphics::{Direct3D12::*,Dxgi::Common::*}};
use crate::descriptor::host::photo_book::RView;
#[path="r_scalar_logic.rs"]mod logic;
use logic::{Span,Position};
use std::collections::BTreeMap;
pub(crate) fn on()->bool{static E:OnceLock<bool>=OnceLock::new();*E.get_or_init(||super::on()&&super::super::photo::on()&&std::env::var("VICTORY_NATIVE_TAA_R_BUFFER").as_deref()==Ok("1"))}
victory_core::launch_var!("VICTORY_NATIVE_TAA_R_BUFFER", "0", "Independent R buffer discrimination (1; off: none; with the photo path)");
fn frame()->Option<u64>{if !on(){return None}let f=crate::passframe::list_frame();let first=super::super::FIRST.load(Acquire);(first>0&&f>=first&&f-first<2).then_some(f)}
// Generated from six measured native-stage/translated-host pairs, not PSO names.
include!("r_factor_pins.rs");
const DF:&str="7e8c6766ff376821a38ec4a01a54772d316650b437c88b193330085afb32eac7";
const SIDE:&str="bc2818109c675cbe36a51233953df7be5d0eb07c136600ac0081b9bcb99abedd";
#[path="s_photo_snapshot.rs"]mod snapshot;
#[path="s_photo_pixel.rs"]pub(crate) mod pixel;
#[path="t_blend_pixel.rs"] mod blend_pixel;
#[path="t_blend_om.rs"] mod blend;
#[path="s_photo_om.rs"]pub(crate) mod om;
#[path="s_history_value.rs"]pub(crate) mod measured_history;
#[derive(Clone)]enum Source{Static(RView),Rebuilt(Arc<crate::draw::object_motion::binding::PhotoRaw>)}
impl Source{
 fn valid(&self)->bool{match self{Self::Static(v)=>v.live.load(Acquire),Self::Rebuilt(v)=>v.guard.valid()}}
 fn parts(&self)->(&Arc<crate::shadow::Shadow>,u64,u64,u64){match self{Self::Static(v)=>(&v.sh,v.offset,v.bytes,v.generation),Self::Rebuilt(v)=>(&v.sh,v.offset,v.bytes,v.generation)}}
}
#[derive(Clone)]pub(crate) struct Binding{param:u32,role:u8,stage:usize,slot:u32,t:u8,dw:u32,word:u32,view:Option<Source>,res:ID3D12Resource,guard:Guard}
impl Binding{fn current(&self)->bool{self.guard.load(Acquire)&&self.view.as_ref().is_none_or(Source::valid)}
 fn span(&self)->Option<Span>{let (sh,off,n,generation)=self.view.as_ref()?.parts();if !self.current()||sh.buffer!=self.res||n<8||generation==0{return None}
 Some(Span{native:self.res.as_raw() as usize,allocation:Arc::as_ptr(sh)as usize,byte:off.checked_add(4)?,generation})}}
static ANCHOR_REJECT:AtomicBool=AtomicBool::new(false);
static CAUSES:LazyLock<Mutex<BTreeMap<(usize,&'static str),usize>>>=LazyLock::new(Default::default);
static REJ:AtomicUsize=AtomicUsize::new(0);
fn skip(why:&'static str,i:usize){if i>=6{ANCHOR_REJECT.store(true,Release)}REJ.fetch_add(1,Relaxed);let first={let mut m=CAUSES.lock().unwrap_or_else(|e|e.into_inner());let n=m.entry((i,why)).or_default();*n+=1;*n==1};if first{tracing::info!(target:"victory_gpu::native_taa",why,i,"NTRBUF_REJECT unknown, not a mismatch")}}
pub(crate) fn bound(s:&mut State,p:&HostPipeline,st:&crate::pipeline::host::Stage,values:&[u32],made:&[(u8,u32)]){
 if frame().is_none(){return}let Some((param,_))=st.user_data else{return};s.history.rbuf.retain(|b|b.param!=param);
 if s.history.pso!=p.pso.as_raw()as usize||s.history.frame!=crate::passframe::list_frame()||s.recording==0||s.tables_gone||!s.host_heaps_set||s.heaps!=s.host_heaps{return}
 let name=st.shader.hash.as_str();let exact=if p.compute&&p.stages.len()==1&&name=="df11dcd012cd7382"{6}else if !p.compute&&st.shader.stage=="pixel"&&name=="00fae01469d3945d"{7}
 else if !p.compute&&st.shader.stage=="pixel"{let Some(i)=PINS.iter().position(|x|x.0.starts_with(name)&&name.len()==16&&blake3::Hash::from_bytes(st.shader.full_hash).to_hex().as_str()==x.0)else{return};i}else{return};
 // S uses only the existing ordinary fenced df11 T90/T129 witnesses; never recertify this anchor.
 if exact==6&&om::enabled(){return}
 let tx=st.translated();if (exact==6&&tx.host.dxil.len()!=39568)||(exact==7&&tx.host.dxil.len()!=6530){return}let expected=if exact==6{DF}else if exact==7{SIDE}else{PINS[exact].1};if blake3::hash(&tx.host.dxil).to_hex().as_str()!=expected{return}
 let Some((registered,native))=s.native_slot_heap else{return};crate::descriptor::with_heap(registered,|g|{
 let Some(h)=g.native_trace_host_if_made()else{return};if g.samplers()||h.heap.as_raw()as usize!=native{return}
 for u in &tx.used{if u.root!=RootType::Table{continue}let(t,dw)=(u.slot,u.table_offset_dwords);
 let role=if exact<6&&t==0&&dw==PINS[exact].2&&u.kind==ResourceType::Srv{1}else if exact==7&&t==1&&dw==24&&u.kind==ResourceType::Uav{2}
 else if exact==6&&t==0&&dw==32&&u.lower_bound==90&&u.kind==ResourceType::Srv{3}else if exact==6&&t==1&&dw==56&&u.lower_bound==129&&u.kind==ResourceType::Srv{4}else{continue};
 let found=(||->Result<Binding,&'static str>{
 let mut words=tx.host.user_data.iter().filter(|w|w.root==RootType::Table&&w.slot==t);let word=words.next().ok_or("missing_uploaded_word")?;
 if words.next().is_some()||word.dword!=0{return Err("ambiguous_or_nonbase_uploaded_word")}let base=*values.get(word.index as usize).ok_or("uploaded_word_outside_payload")?;
 if base%32!=0||dw%8!=0{return Err("unaligned_uploaded_table_or_slot")}
 let slot=base.checked_add(dw.checked_mul(4).ok_or("table_offset_overflow")?).ok_or("table_base_overflow")?/32;
 let cap=victory_shader::emit::view_heap_limit();if cap!=0 && slot>=cap{return Err("slot_beyond_emit_heap_limit")}
 let mut mm=made.iter().filter(|a|a.0==t);let rebuilt=mm.next().copied();if mm.next().is_some(){return Err("duplicate_uploads_of_table")}
 let dynamic=slot>=h.count();let heap_key=std::ptr::from_ref(g)as usize;
 if dynamic{if rebuilt!=Some((t,base)){return Err("dynamic_base_not_uploaded_here")}
 if !s.dynamic.iter().any(|&(key,lo,n)|key==heap_key&&slot.checked_sub(lo).is_some_and(|v|v<n)){return Err("slot_not_leased_to_recording")}}
 else{if rebuilt.is_some(){return Err("rebuilt_in_static_arena")}let Some(crate::draw::Root::Table(handle))=s.roots_ref(p.compute).get(usize::from(t))else{return Err("static_table_not_bound")};
 if handle.checked_sub(g.start)!=Some(u64::from(base))||g.index(*handle)!=Some(base/32)||g.index(handle.checked_add(u64::from(dw)*4).ok_or("handle_overflow")?)!=Some(slot){return Err("static_handle_not_uploaded_slot")}}
 let guard=slot_guard(native,slot).ok_or("slot_guard_cap")?;let res=h.finish_retained(slot,dynamic).ok_or("no_retained_final_resource")?;
 let view=if role==4{let d=unsafe{res.GetDesc()};if d.Dimension!=D3D12_RESOURCE_DIMENSION_TEXTURE2D||d.Width!=2560||d.Height!=1440||d.Format!=DXGI_FORMAT_R16G16B16A16_FLOAT||d.DepthOrArraySize!=1||d.MipLevels!=1||d.SampleDesc.Count!=1{return Err("t129_format_or_extent")}None}
 else if dynamic{if role!=1{return Err(if role==2{"typed_side_rebuild_not_certified"}else{"use_ordinary_df11_anchor"})}
 let v=crate::draw::object_motion::binding::photo_final_raw(s,h,heap_key,t,base,dw,slot,s.recording)?;
 if v.sh.buffer!=res||v.bytes<8||!v.guard.valid(){return Err("rebuilt_final_owner_range_or_generation_conflict")}Some(Source::Rebuilt(Arc::new(v)))}
 else{let v=h.r_primary(slot,role==2).ok_or("missing_authored_static_primary_range")?;if v.sh.buffer!=res||v.bytes<8||!v.live.load(Acquire){return Err("static_final_owner_range_or_generation_conflict")}Some(Source::Static(v))};
 if !guard.load(Acquire){return Err("binding_invalidated_before_publication")}Ok(Binding{param,stage:exact,role,slot,t,dw,word:word.index,view,res,guard})})();
 match found{Ok(b)=>s.history.rbuf.push(b),Err(why)=>skip(why,exact)}
 }});
}
const W:u32=2560;const H:u32=1440;const STRIPES:u32=8;const ROW:u64=W as u64*8;const HALF:u64=ROW*STRIPES as u64;
fn side_rtv(s:&State,p:&HostPipeline)->Option<ID3D12Resource>{if !s.targets_set||p.scene_rt_flags.first().copied()?&7==0{return None}let (buf,_)=s.host_targets.as_ref()?;let (id,tag)=*buf.first()?;let r=crate::descriptor::rtv_record(*s.target_handles.first()?)?;let d=r.desc()?;if d.Format!=DXGI_FORMAT_R32G32B32A32_FLOAT||d.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D||unsafe{d.Anonymous.Texture2D.PlaneSlice!=0||d.Anonymous.Texture2D.MipSlice!=0}{return None}let c=crate::resource::made_copy(r.resource)?;let x=unsafe{c.texture.GetDesc()};(id!=0&&c.texture.as_raw()as usize==id&&r.key()==tag&&c.base==0&&c.tiled.is_none()&&x.Format==d.Format&&x.Width==1&&x.Height==1&&x.MipLevels==1&&x.DepthOrArraySize==1&&x.SampleDesc.Count==1).then(||c.texture.clone())}
struct Target{c:Arc<crate::resource::HostTexture>,serial:u64}
fn target(s:&State,p:&HostPipeline)->Option<Target>{if !s.targets_set||p.scene_rt_flags.first().copied()?&7==0{return None}
 let (buf,_)=s.host_targets.as_ref()?;if buf.len()!=s.target_handles.len(){return None}let (id,key)=*buf.first()?;if buf.iter().filter(|(x,_)|*x==id).count()!=1{return None}let rec=crate::descriptor::rtv_record(*s.target_handles.first()?)?;let d=rec.desc()?;
 if d.ViewDimension!=D3D12_RTV_DIMENSION_TEXTURE2D||d.Format!=DXGI_FORMAT_R16G16B16A16_FLOAT||unsafe{d.Anonymous.Texture2D.MipSlice!=0||d.Anonymous.Texture2D.PlaneSlice!=0}{return None}
 let c=crate::resource::made_copy(rec.resource)?;let rd=unsafe{c.texture.GetDesc()};if id==0||c.texture.as_raw()as usize!=id||rec.key()!=key||c.base!=0||c.tiled.is_some()||rd.Width!=W as u64||rd.Height!=H||rd.MipLevels!=1||rd.DepthOrArraySize!=1||rd.SampleDesc.Count!=1||rd.Format!=d.Format{return None}Some(Target{serial:c.serial,c})}
fn stripes(list:&HostList,t:&Target,rb:&ID3D12Resource,after:bool)->bool{let r=&t.c.texture;if list.native_sr_copy_state(&t.c)!=Some(D3D12_RESOURCE_STATE_RENDER_TARGET){return false}
 unsafe{list.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_RENDER_TARGET,D3D12_RESOURCE_STATE_COPY_SOURCE)]);
 for j in 0..STRIPES{let y=(2*j+1)*H/(2*STRIPES);let src=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(r),Type:D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{SubresourceIndex:0}};
 let dst=D3D12_TEXTURE_COPY_LOCATION{pResource:std::mem::transmute_copy(rb),Type:D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,Anonymous:D3D12_TEXTURE_COPY_LOCATION_0{PlacedFootprint:D3D12_PLACED_SUBRESOURCE_FOOTPRINT{Offset:if after{HALF}else{0}+u64::from(j)*ROW,Footprint:D3D12_SUBRESOURCE_FOOTPRINT{Format:DXGI_FORMAT_R16G16B16A16_FLOAT,Width:W,Height:1,Depth:1,RowPitch:ROW as u32}}}};
 list.list.CopyTextureRegion(&dst,0,0,0,&src,Some(&D3D12_BOX{left:0,top:y,front:0,right:W,bottom:y+1,back:1}));}
 list.list.ResourceBarrier(&[crate::host::transition(r,D3D12_RESOURCE_STATE_COPY_SOURCE,D3D12_RESOURCE_STATE_RENDER_TARGET)]);}list.keep(r);list.keep(rb);true}
pub(crate) struct Packet{f:u64,e:u64,kind:&'static str,bind:Binding,colour:Option<Binding>,tar:Option<Target>,side_rtv:Option<ID3D12Resource>,rb:Option<ID3D12Resource>,witness:Option<om::Ticket>,factor_snapshot:snapshot::Snapshot<Span>,key:usize,_list:ID3D12CommandList,seq:u64,pos:Option<Position>,bad:bool,active:bool}
#[derive(Default)]struct Book{rows:Vec<Packet>,seq:u64,call:u64,counts:[[u8;8];2],omit:[[u32;8];2],done:bool}
static BOOK:LazyLock<Mutex<Book>>=LazyLock::new(Default::default);
fn one(s:&State,role:u8)->Option<Binding>{let mut i=s.history.rbuf.iter().filter(|b|b.role==role);let b=i.next()?;(i.next().is_none()&&b.current()).then(||b.clone())}
fn prepare(s:&State,l:&HostList,kind:&'static str)->Option<Packet>{let f=frame()?;if s.history.frame!=f||s.recording==0||s.history.pso==0||s.host_pipeline!=s.history.pso{return None}
 let p=crate::pipeline::host_pipeline(s.pipeline as crate::object::This)?;if p.pso.as_raw()as usize!=s.host_pipeline{return None}
 let role=if kind=="dispatch"{3}else if one(s,2).is_some(){2}else{1};let bind=one(s,role)?;let colour=if role==3{Some(one(s,4)?)}else{None};let list=l.list.cast::<ID3D12CommandList>().ok()?;
 let side=if role==2{Some(side_rtv(s,p)?)}else{None};let tar=if role==1{Some(target(s,p)?)}else{None};let fi=(f-super::super::FIRST.load(Acquire))as usize;
 let mut b=BOOK.lock().ok()?;let i=bind.stage;let max=if i<6{4}else{8};if b.done||b.counts[fi][i]>=max{b.omit[fi][i]+=1;return None}b.counts[fi][i]+=1;b.seq+=1;let seq=b.seq;drop(b);
 let witness=if om::enabled()&&let Some(t)=&tar{match om::begin(s,l,p,t){Ok(v)=>Some(v),Err(why)=>{skip(why,i);None}}}else{None};
 let rb=if !om::enabled()&&let Some(t)=&tar{let rb=crate::host::host()?.read_back_buffer(HALF*2)?;if !stripes(l,t,&rb,false){skip("RTV state not known at direct draw",i);return None}Some(rb)}else{None};
 Some(Packet{f,e:s.recording,kind,bind,colour,tar,side_rtv:side,rb,witness,factor_snapshot:Default::default(),key:list.as_raw()as usize,_list:list,seq,pos:None,bad:false,active:true})}
pub(crate) fn begin(s:&State,l:&HostList,kind:&'static str,a:u32,b:u32)->(Option<Packet>,Option<measured_history::Ticket>){if a==0||b==0{return (None,None)}let h=measured_history::begin(s,l,kind,a,b);let p=prepare(s,l,kind);
 if let Some(om::Ticket::Blend(w))=p.as_ref().and_then(|v|v.witness.as_ref()){blend::start_query(l,w)}
 (p,h)}
pub(crate) fn end(l:&HostList,(p,h):(Option<Packet>,Option<measured_history::Ticket>)){
 if let Some(om::Ticket::Blend(w))=p.as_ref().and_then(|v|v.witness.as_ref()){blend::finish_query(l,w)}
 measured_history::end(l,h);end_original(l,p)}
fn end_original(l:&HostList,p:Option<Packet>){if let Some(mut p)=p{if let Some(w)=&p.witness{om::end(l,w)}
if let(Some(t),Some(rb))=(&p.tar,&p.rb){p.bad|=!stripes(l,t,rb,true)}
if let Ok(mut b)=BOOK.lock()&& !b.done{b.rows.push(p)}}}
pub(crate) fn dispatched(s:&State,l:&HostList,kind:&'static str,n:[u32;3]){if kind=="dispatch"&&n.iter().all(|&x|x!=0){end_original(l,prepare(s,l,kind));}}
pub(crate) fn reset(l:&HostList){measured_history::reset(l);if !on(){return}
if let Some(k)=super::super::list_key(l)&&let Ok(mut b)=BOOK.lock(){for p in &mut b.rows{if p.key==k{p.active=false}}}}
fn pixels(p:&Packet)->Option<usize>{let rb=p.rb.as_ref()?;let mut ptr=std::ptr::null_mut();unsafe{rb.Map(0,Some(&D3D12_RANGE{Begin:0,End:(2*HALF)as usize}),Some(&mut ptr)).ok()?;}
 let out=if ptr.is_null(){None}else{let bytes=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),(2*HALF)as usize)};let(a,b)=bytes.split_at(HALF as usize);logic::ink(a,b)};unsafe{rb.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))};out}
pub(crate) fn send(q:usize,fence:u64,lists:&[Option<ID3D12CommandList>],from:usize){measured_history::send(q,fence,lists,from);if !on(){return}let first=super::super::FIRST.load(Acquire);if first==0{return}let Ok(mut book)=BOOK.lock()else{return};if book.done{return}
 book.call+=1;let call=book.call;for (i,l)in lists.iter().enumerate(){let Some(l)=l else{continue};let key=l.as_raw()as usize;for p in &mut book.rows{if !p.active||p.key!=key{continue}p.bad|=p.pos.is_some()||q==0||fence==0||!p.bind.current()||p.colour.as_ref().is_some_and(|x|!x.current());
 if p.bind.role==1{p.factor_snapshot.submit(q,fence,if p.bad{None}else{p.bind.span()});}
 p.pos=Some(Position{q,fence,call,list:from+i,seq:p.seq});}}
 if let Some(done)=crate::host::r_scalar_done(q){for p in book.rows.iter_mut().filter(|p|p.bind.role==1){p.factor_snapshot.poll(q,done,if p.bad{None}else{p.bind.span()});}}
 if crate::passframe::issued_frame()<=first.saturating_add(6){return}
 let completed=crate::host::r_scalar_done(q);let Some(done)=completed else{return};if done!=u64::MAX&&book.rows.iter().filter_map(|x|x.pos).any(|p|p.q==q&&p.fence>done){return}
 let ok=|p:&Packet|!p.bad&&done!=u64::MAX&&p.pos.is_some_and(|j|j.q==q&&j.fence!=0&&j.fence<=done)&&(if p.bind.role==1{p.factor_snapshot.value().is_some()}else{p.bind.current()})&&p.colour.as_ref().is_none_or(|b|b.current());
 for p in book.rows.iter().filter(|x|x.bind.role==1){let Some(t)=&p.tar else{continue};let ink=if ok(p){pixels(p)}else{None};
 if let Some(w)=&p.witness{let mask=if ok(p){om::counts(w)}else{None};if let om::Ticket::Blend(b)=w{
 if crate::list::coverage_on()&&p.bind.stage==4{
 let samples=if ok(p){blend::samples(b)}else{None};let coverage=blend::coverage(b,mask,samples);
 tracing::info!(target:"victory_gpu::native_taa",frame=p.f,host=PINS[p.bind.stage].1,epoch=p.e,list=p.key,pos=?p.pos,serial=t.serial,seq=p.seq,factor=?p.factor_snapshot.value(),
   samples_whole_draw=?samples,tag_private_alpha=?coverage.as_ref().map(|v|v.tagged),sampled_distinct_lower_upper=?coverage.as_ref().map(|v|[v.lower,v.upper]),sampled_covered_by_row=?coverage.as_ref().map(|v|v.covered),sampled_unknown_by_row=?coverage.as_ref().map(|v|v.unknown),
   "NTUCOVER_RESULT independent occlusion and known changed texels; zero is not unity");}
 tracing::info!(target:"victory_gpu::native_taa",frame=p.f,host=PINS[p.bind.stage].1,epoch=p.e,list=p.key,pos=?p.pos,factor=?p.factor_snapshot.value(),target=t.c.texture.as_raw()as usize,serial=t.serial,changed_rgb_and_examined_reference_equal=?mask,"NTTGAIN_EXPORT original/referent/neutral, same destination blending; examined pixels NOT coverage");}else{tracing::info!(target:"victory_gpu::native_taa",frame=p.f,host=PINS[p.bind.stage].1,epoch=p.e,list=p.key,pos=?p.pos,factor=?p.factor_snapshot.value(),target=t.c.texture.as_raw()as usize,serial=t.serial,changed_rgb_and_covered=?mask,"NTSGAIN_EXPORT same original draw, selected-arm FP16 counterfactual in private MRT1, no scene-wide inference");}}
 let mut df=book.rows.iter().filter(|d|d.bind.role==3&&d.f==p.f&&d.pos.is_some());let d=df.next();let df_unique=df.next().is_none()&&book.omit[(p.f-first)as usize][6]==0;
 let d=d.filter(|d|df_unique&&ok(d)&&ok(p)&&logic::before(p.pos.unwrap(),d.pos.unwrap())&&d.colour.as_ref().is_some_and(|b|b.res==t.c.texture));
 // Distinguish an independently seen preceding 00fa from a guessed last writer. Multiple prior observations,
 // capped windows or missing captures cannot yield a "neither" classification.
 let mut side=book.rows.iter().filter(|s|s.bind.role==2&&(s.f==p.f||s.f.checked_add(1)==Some(p.f))&&s.pos.is_some()&&p.pos.is_some()&&logic::before(s.pos.unwrap(),p.pos.unwrap()));
 let a=side.next();let a=a.filter(|a|side.next().is_none()&&ok(a)&&book.omit.iter().all(|v|v[7]==0));
 let fs=if ok(p){p.factor_snapshot.value()}else{None};let sx=a.and_then(|a|a.bind.span());let tx=d.and_then(|d|d.bind.span());let alias=match(fs,d,ink){(Some(f),Some(_),Some(x))if x>0&&!ANCHOR_REJECT.load(Acquire)=>logic::classify(f,sx,tx),_=>logic::Alias::Unknown};
 tracing::info!(target:"victory_gpu::native_taa",frame=p.f,kind=p.kind,list=p.key,epoch=p.e,pos=?p.pos,stage=PINS[p.bind.stage].0,host=PINS[p.bind.stage].1,
 factor_fenced=fs.is_some(),rebuilt=matches!(p.bind.view,Some(Source::Rebuilt(_))),factor_slot=p.bind.slot,factor_table=p.bind.t,factor_dw=p.bind.dw,factor_word=p.bind.word,factor=?fs,side=?sx,t90=?tx,side_rtv=?a.and_then(|a|a.side_rtv.as_ref()).map(|x|x.as_raw()as usize),side_pos=?a.and_then(|a|a.pos),df_pos=?d.and_then(|d|d.pos),
 observed_side_bytes=?(fs.zip(sx).and_then(|(a,b)|logic::same(a,b))),observed_t90_bytes=?(fs.zip(tx).and_then(|(a,b)|logic::same(a,b))),df_t129_slot=?d.and_then(|p|p.colour.as_ref()).map(|b|b.slot),df_t129_guard=?d.and_then(|p|p.colour.as_ref()).map(|b|Arc::as_ptr(&b.guard)as usize),t129_join=d.is_some(),rt=t.c.texture.as_raw()as usize,rt_serial=t.serial,changed_rgb_texels=?ink,examined=STRIPES*W,?alias,"NTRBUF_RESULT four-byte intervals; changed-stripe evidence only; no shader coverage, scalar-value or SDK admission");
 }
 tracing::info!(target:"victory_gpu::native_taa",causes=?*CAUSES.lock().unwrap_or_else(|e|e.into_inner()),counts=?book.counts,omitted=?book.omit,rejected=REJ.load(Relaxed),completed=done,"NTRBUF_END absent/unmeasured is unknown");
 book.rows.clear();book.done=true;RM.lock().unwrap_or_else(|p|p.into_inner()).clear();RMON.store(false,Release);
}
static RMON:AtomicBool=AtomicBool::new(false);
static RM:LazyLock<Mutex<BTreeMap<(usize,u32),Weak<AtomicBool>>>>=LazyLock::new(Default::default);
pub(crate) fn monitor()->bool{RMON.load(Acquire)}
pub(super) fn slot_guard(h:usize,i:u32)->Option<Guard>{let mut m=RM.lock().ok()?;if let Some(x)=m.get(&(h,i)).and_then(Weak::upgrade){return Some(x)}
 if m.len()>=192{m.retain(|_,w|w.strong_count()!=0);if m.len()>=192{return None}}
 let g=Arc::new(AtomicBool::new(true));m.insert((h,i),Arc::downgrade(&g));RMON.store(true,Release);Some(g)}
pub(crate) fn invalidate(h:usize,first:u32,n:u32){if !monitor(){return}let mut m=RM.lock().unwrap_or_else(|x|x.into_inner());if n==1{
 if let Some(g)=m.remove(&(h,first)).and_then(|w|w.upgrade()){g.store(false,Release)}}
 else{m.retain(|&(k,i),v|{if k==h&&i.checked_sub(first).is_some_and(|x|x<n){if let Some(g)=v.upgrade(){g.store(false,Release)}false}else{v.strong_count()!=0}});}
 if m.is_empty(){RMON.store(false,Release)}}
