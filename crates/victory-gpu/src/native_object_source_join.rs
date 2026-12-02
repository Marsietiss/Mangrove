//! Read-only diagnostic correspondence. No result of this module is an SDK input.
//! Captured bytes and clip matches are not logical IDs, and the recorded copy
//! does not provide a complete writer census across submissions/alias heaps.
use super::*;
use std::collections::HashMap;
type Content=([(u16,[u32;3]);3],u32);
fn content(s:&source::Footprint)->Content{(std::array::from_fn(|i|(s.vertices[i].selected_index,s.vertices[i].bits)),s.packed)}
#[derive(Default)]pub(super) struct Audit{built:bool,pairs:HashMap<(usize,usize),(usize,usize)>,calls:u64,arithmetic:u64,visible:u64}
impl Audit{pub(super)fn built(&self)->bool{self.built}}
fn id(k:&geom::Key)->Id{[k.root,k.instance,k.index]}
pub(super)fn valid(t:&Ticket,s:ImageSite)->bool{!t.bad&&t.done&&t.f==s.frame&&t.rt.as_raw()as usize==s.velocity&&t.submit.as_ref().is_some_and(|(q,v,_)|*q==s.queue&&*v<s.fence)}
fn z_ok(a:f64,b:f32)->bool{b.is_finite()&&a.is_finite()&&a>0.&&a<1.&&b>0.&&b<1.&&(a-f64::from(b)).abs()<=a.abs().min(f64::from(b).abs())*0.005}

// Mapping is CPU-only, after the original private readback's completed fence; no GPU commands,
// no staging allocation, and only this one draw contributes to this map.
fn read_scope(t:&Ticket)->Option<HashMap<source::Primitive,Option<source::Footprint>>>{
 let expected=t.source_count?;if expected.unsupported!=0||expected.lanes!=t.x as usize*128||expected.nondeg!=t.rows.len(){return None}
 let h=t.submit.as_ref()?;let finished=unsafe{h.2.GetCompletedValue()};if finished==u64::MAX||finished<h.1{return None}
 let owners=t.owners.as_ref()?;let rr=owners.id();let n=source::header()+116*expected.lanes;
 if unsafe{t.back.GetDesc()}.Width!=n as u64{return None}
 let mut ptr=std::ptr::null_mut();let region=D3D12_RANGE{Begin:0,End:n};
 if unsafe{t.back.Map(0,Some(&region),Some(&mut ptr))}.is_err(){return None}
 struct Map<'a>(&'a ID3D12Resource);impl Drop for Map<'_>{fn drop(&mut self){unsafe{self.0.Unmap(0,Some(&D3D12_RANGE{Begin:0,End:0}))}}}
 let _guard=Map(&t.back);if ptr.is_null(){return None}
 let bytes=unsafe{std::slice::from_raw_parts(ptr.cast::<u8>(),n)};
 source::complete_map(&bytes[source::header()..],t.x,rr,expected)
}

fn prepare(b:&mut Book,old:ImageSite,new:ImageSite){
 let Some((o,n,c))=b.seal.as_ref()else{return};if *o!=old||*n!=new||b.source_join.built{return}
 if b.tickets.iter().any(|t|!t.done&&!t.bad&&t.submit.as_ref().is_some_and(|(q,f,_)|*q==old.queue&&*f<if t.f==old.frame{old.fence}else{new.fence})){return}
 if b.indexed!=b.tickets.iter().filter(|t|t.done).count(){return}

 b.source_join.built=true;
 if b.bad!=[false;2]||c.blocked{tracing::info!(target:"victory_gpu::native_taa",frame=b.arm,index_bad=?b.bad,census_blocked=c.blocked,"NTOBJECT_SRC_CUT incomplete index/census");return}
 let mut counts=[[0usize;6];2];let mut old_retained=[0usize;2];let mut largest=[0usize;2];let mut matches=[0usize;14];let mut roles=[0usize;8];let mut transform=[0usize;2];let mut edges=0;
 for t in &b.tickets {let k=if valid(t,old){0}else if valid(t,new){1}else{continue};let x=&mut counts[k];x[0]+=1;
   if let Some(s)=t.source_count{old_retained[k]+=s.supported.min(2049);x[1]+=s.nondeg;x[2]+=s.supported;x[3]+=s.unsupported;x[4]+=usize::from(s.supported>2048);largest[k]=largest[k].max(s.supported)}else{x[5]+=1}
   if (k==0&&t.transform.current.is_some())||(k==1&&t.transform.previous.is_some()){transform[k]+=1}if k==1&&t.edge.is_some(){edges+=1}
 }
 // Nested loops run over at most 24+24 issued captures. A pair must be one-to-one
 // in the *complete submitted census*, not just unique among captured tickets.
 for(oi,p)in b.tickets.iter().enumerate().filter(|(_,t)|valid(t,old)){
  let Some(po)=&p.owners else{continue};let os=po.id();
  for(ni,t)in b.tickets.iter().enumerate().filter(|(_,t)|valid(t,new)){
   let Some(no)=&t.owners else{continue};let ns=no.id();
   let mask=(0..3).fold(0usize,|v,k|v|(((os[k]==ns[k])as usize)<<k));roles[mask]+=1;
   if mask&5!=5||!c.scoped5(os,ns){continue}matches[0]+=1;
   if !p.source_count.is_some_and(|s|s.unsupported==0&&s.nondeg==p.rows.len())||!t.source_count.is_some_and(|s|s.unsupported==0&&s.nondeg==t.rows.len()){matches[1]+=1;continue}
   let (Some(a),Some(z))=(read_scope(p),read_scope(t))else{matches[2]+=1;continue};matches[3]+=1;
   let off=ns[1].1.checked_add(64);
   for (key,nrow)in &z{let Some(orow)=a.get(key)else{continue};
    let(Some(of),Some(nf))=(orow,nrow)else{matches[4]+=1;continue};matches[5]+=1;
    if !c.excludes_joint_alias(0,os,of.hulls())||!c.excludes_joint_alias(1,ns,nf.hulls()){matches[6]+=1;continue}
    // Keep only row locations for this independent diagnostic. It deliberately precedes
    // the required instance-copy edge and cannot mint an ordered or semantic match.
    if precopy::precopy_on()&&!b.abstain.contains(&os)&&!b.abstain.contains(&ns)
       &&let Some(Some((j,row)))=b.index[0].key.get(&of.key)
       &&let Some(Some((j2,nrowi)))=b.index[1].key.get(&nf.key)
       &&*j==oi&&*j2==ni {b.precopy.add((oi,*row),(ni,*nrowi));}
    let Some(off)=off else{continue};if !c.unique_role_span(0,1,os,(os[1].0,os[1].1,60))||!c.unique_role_span(1,1,ns,(ns[1].0,off,60)){matches[7]+=1;continue}
    let Some((from,at,to,dst))=&t.edge else{matches[8]+=1;continue};
    if from.as_raw()as usize!=os[1].0||*at!=os[1].1||to.as_raw()as usize!=ns[1].0||*dst!=off{matches[9]+=1;continue}
    let(Some((oq,ofe,_)),Some((nq,nfe,_)))=(&p.submit,&t.submit)else{continue};if oq!=nq||ofe>=nfe{continue}matches[10]+=1;
    let(Some(w),Some(v))=(p.transform.current,t.transform.previous)else{matches[11]+=1;continue};if w!=v{matches[12]+=1;continue}
    let Some(Some((j,row)))=b.index[0].key.get(&of.key)else{continue};let Some(Some((j2,nrowi)))=b.index[1].key.get(&nf.key)else{continue};if *j!=oi||*j2!=ni{continue}
    matches[13]+=1;b.source_join.pairs.insert((ni,*nrowi),(oi,*row));
   }
  }
 }
 if precopy::precopy_on(){b.precopy.inventory(b.arm);}
 let legacy_aggregate=old_retained.iter().sum::<usize>()>32768;
 tracing::info!(target:"victory_gpu::native_taa",frame=b.arm,draws=?[counts[0][0],counts[1][0]],nondeg=?[counts[0][1],counts[1][1]],supported=?[counts[0][2],counts[1][2]],unsupported=?[counts[0][3],counts[1][3]],
   prior_per_draw_over_2048=?[counts[0][4],counts[1][4]],prior_clipped_counts=?old_retained,prior_aggregate_over_32768=legacy_aggregate,peak_single_draw=?largest,missing_maps=?[counts[0][5],counts[1][5]],
   full_role_mask_crossproduct=?roles,transform_words_by_frame=?transform,prior_copy_records=edges,"NTOBJECT_SRC_SCOPE full source counts before pairwise streaming");
 tracing::info!(target:"victory_gpu::native_taa",frame=b.arm,scoped5_pairs=matches[0],partial_source_draw_pairs=matches[1],unavailable_readback_pairs=matches[2],exhaustive_pairs=matches[3],duplicate_physical=matches[4],unique_physical=matches[5],
    competing_scope=matches[6],instance_alias=matches[7],missing_copy=matches[8],other_copy=matches[9],ordered_copy_from_old_current=matches[10],missing_transform_load=matches[11],changed_transform=matches[12],eligible_old_raster=matches[13],
    missing_uninterrupted_write_generation=matches[13],"NTOBJECT_SRC_CUT complete per scope, unsupported pairs abstain; not entity identity");

}
pub(super) fn observe(b:&mut Book,old:ImageSite,new:ImageSite,xy:[u32;2],sample:(f32,&[f32])){
 prepare(b,old,new);if !b.source_join.built||b.source_join.pairs.is_empty()||sample.1.len()!=4{return}
 let Some((o,n,_))=&b.seal else{return};if *o!=old||*n!=new{return}
 b.source_join.calls+=1;let mut possible=0usize;let mut visible=0usize;
 if let Some(indices)=b.index[1].area.get(&(xy[0]/64,xy[1]/64)){for &(ti,ri)in indices{
  let c=&b.tickets[ti].rows[ri];let Some(&(oi,oj))=b.source_join.pairs.get(&(ti,ri))else{continue};let p=&b.tickets[oi].rows[oj];
  if let Some((_,z))=geom::delta(c.cur,c.other,p.cur,xy,new.extent){possible+=1;if z_ok(z[0],sample.0)&&sample.1.iter().all(|d|z_ok(z[1],*d)){visible+=1}}
 }}
 b.source_join.arithmetic+=u64::from(possible==1);b.source_join.visible+=u64::from(possible==1&&visible==1);
 if b.source_join.calls.is_power_of_two(){tracing::info!(target:"victory_gpu::native_taa",frame=old.frame,queries=b.source_join.calls,unique_preclip_and_old_sv=b.source_join.arithmetic,unique_depth_agreement=b.source_join.visible,
 authority="missing_uninterrupted_source_and_destination_write_generations",accepted=0,"NTOBJECT_SRC_PIXEL measured old SV and center/2x2 depth; no correspondence published");}
}
