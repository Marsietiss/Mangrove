use super::*;
use crate::native::{ComputeIo,RootParam};

fn fixture()->(NativeProgram,Container<'static>){
    let mut words=vec![0xbe82_0300u32,0xbe83_0380,0x7e00_0280,0x7e02_0280,
        0x7e04_02f2,0x7e06_02f2,0x7e08_02f2,0x7e0a_02f2];
    for (dw,_) in UAV {
        // Scalar table base s[2:3], one 8-dword descriptor, separate 2D store.
        words.extend([0xf40c_0201,0xfa00_0000+4*dw,0xf020_3f08,0x0002_0200]);
    }
    words.push(0xbf81_0000);
    let n=NativeProgram { stage:HwStage::Cs,wave64:false,vgprs:16,
        io:StageIo::Cs(ComputeIo{rsrc2:2,threads:[8,8,1]}),
        layout:vec![RootParam {root:RootType::Table,table_offset_dwords:0,sgprs:1,base_register:0,user_data:0,slot:1}],
        used:UAV.iter().map(|&(dw,reg)|UsedResource{kind:ResourceType::Uav,root:RootType::Table,
            table_offset_dwords:dw,lower_bound:reg,stride:4,dwords:8,user_data:0,slot:1}).collect(),
        code:words.into_iter().flat_map(u32::to_le_bytes).collect()};
    (n,Container {digest:[0;16],version:(1,0),parts:vec![]})
}
fn original(c:&Container,n:&NativeProgram)->HostShader{
    let p=crate::spill::build(n).unwrap();
    let st=structure::structure(&p).unwrap();
    let res=crate::resource::track(&p,&n.layout,n.stage,Some(&st)).unwrap();
    let io=crate::io::raise(&p,n).unwrap();
    super::super::emit_program(c,n,&p,&st,&io,&res).unwrap().0
}

#[test]
fn all_six_outputs_reference_and_sidecar(){
    let (n,c)=fixture();
    let baseline=original(&c,&n);
    let (v,plan)=for_program(&c,&n,&baseline).unwrap();
    assert_eq!(plan.sites.len(),6);
    assert_ne!(v.dxil,baseline.dxil);
    let mut a=Attempt::new(&plan,true);
    let dropped:Vec<_>=plan.sites.iter().filter_map(|(&s,w)|a.store(s).unwrap().then_some(w.register)).collect();
    assert_eq!(dropped,vec![12]);assert!(a.done());
    for reg in [10,13,17,19,11] {assert!(plan.sites.values().any(|w|w.register==reg));}
}
#[test]
fn reject_wrong_metadata_and_wrong_selected_shader(){
    let (mut n,c)=fixture();
    let mut baseline=original(&c,&n);
    baseline.dxil.push(0);
    assert!(for_program(&c,&n,&baseline).is_err());
    baseline.dxil.pop();
    n.used[5].lower_bound=10;
    assert!(for_program(&c,&n,&baseline).is_err());
}
#[test]
fn reject_read_after_write_of_main(){
    let (mut n,c)=fixture();
    let end=n.code.split_off(n.code.len()-4);
    for w in [0xf000_3f88u32,0x0002_0200]{n.code.extend(w.to_le_bytes());}
    n.code.extend(end);
    let p=crate::spill::build(&n).unwrap();let st=structure::structure(&p).unwrap();
    let r=crate::resource::track(&p,&n.layout,n.stage,Some(&st)).unwrap();
    assert!(Plan::new(&n,&p,&r).is_err()); drop(c);
}

#[test]
fn live_aliases_or_unknowns_cannot_be_admitted(){
    let (n,c)=fixture();let original=original(&c,&n);
    let (shader,plan)=for_program(&c,&n,&original).unwrap();
    let v=Variant{shader,writes:plan.sites.into_values().collect(),bindings:plan.bindings,container_blake3:[0;32]};
    let mut rows:Vec<_>=v.bindings.iter().map(|u|{
        let reg=u.lower_bound;
        ExactView{table:1,dword:u.table_offset_dwords,kind:u.kind,reg,
            storage:Storage::Placed{object:reg as usize,heap:9,first:u64::from(reg)*4096,bytes:4096},
            tex2d:Some(([2560,1440],if reg==13 {61} else {10}))}
    }).collect();
    assert!(v.admit_views([320,180,1],12,&rows).is_some());
    let idx=rows.iter().position(|r|r.reg==17).unwrap();
    rows[idx].storage=Storage::Placed{object:17,heap:9,first:12*4096+20,bytes:4096};
    assert!(v.admit_views([320,180,1],12,&rows).is_none());
    rows[idx].storage=Storage::Unknown;
    assert!(v.admit_views([320,180,1],12,&rows).is_none());
    rows[idx].storage=Storage::ExplicitNull;
    assert!(v.admit_views([320,180,1],12,&rows).is_some());
}
