use std::{ffi::c_void, os::windows::ffi::OsStrExt};
use windows::core::{GUID, HRESULT, Interface};
use windows::Win32::Graphics::Direct3D::Dxc::*;
use windows_sys::Win32::{Foundation::{HMODULE,FreeLibrary},System::LibraryLoader::*};

fn hash(b:&[u8],pin:&str)->bool{blake3::hash(b).to_hex().as_str()==pin}
struct Library(HMODULE);
impl Drop for Library {fn drop(&mut self){unsafe{FreeLibrary(self.0);}}}
impl Library {
    fn open(file:&str)->Result<Self,String>{
        let path=crate::native_dxc_runtime::path(file,true)?;
        let wide:Vec<_>=path.as_os_str().encode_wide().chain(Some(0)).collect();
        let module=unsafe{LoadLibraryExW(wide.as_ptr(),std::ptr::null_mut(),LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_SYSTEM32)};
        if module.is_null(){Err(format!("DXC could not load {}: {}",path.display(),std::io::Error::last_os_error()))}else{Ok(Self(module))}
    }
    fn interface<T:Interface>(&self,class:&GUID)->Result<T,String>{
        type Create=unsafe extern "system" fn(*const GUID,*const GUID,*mut *mut c_void)->HRESULT;
        let f=unsafe{GetProcAddress(self.0,c"DxcCreateInstance".as_ptr().cast())}.ok_or("missing DxcCreateInstance")?;
        let f:Create=unsafe{std::mem::transmute(f)};let mut p=std::ptr::null_mut();
        unsafe{f(class,&T::IID,&mut p)}.ok().map_err(|e|e.to_string())?;
        if p.is_null(){return Err("motion: null SDK interface".into())}
        Ok(unsafe{T::from_raw(p)})
    }
}
fn result(r:&IDxcOperationResult)->Result<IDxcBlob,String>{
    unsafe{r.GetStatus()}.map_err(|e|e.to_string())?.ok().map_err(|e|e.to_string())?;
    unsafe{r.GetResult()}.map_err(|e|e.to_string())
}
fn bytes(b:&IDxcBlob)->Result<&[u8],String>{
    let (p,n)=unsafe{(b.GetBufferPointer(),b.GetBufferSize())};
    if p.is_null()||n==0||n>16*1024*1024{return Err("motion: SDK blob bounds".into())}
    Ok(unsafe{std::slice::from_raw_parts(p.cast(),n)})
}


const SITES:&[(&str,&str,usize,usize,[(usize,u32,u32,u32);3])]=&[
 ("dc3f7c35fa042ab8b8b0c182b74bcec7d38b989a55abc6a014281a4614a4d33f","50a99b0e504ecf2e3812330db367486413d21579f35e64910912d13518964d23",38944,23,[(5656,5191,5190,5158),(5657,5209,5208,5153),(5658,5235,5234,5163)]),
 ("281f477f37c8cb630293423e3b2b0f2dd579a97ff9f12c022f2d6009fd4101da","6274edc74ede1720d4a1b4f5960f8ae0065a0984e80e2c8a9a23498628dcba66",38200,23,[(5537,5072,5071,5039),(5538,5090,5089,5034),(5539,5116,5115,5044)]),
 ("9cff993203b5635213770a5f3fcba722202c10cd6cc47528138f20e864586ac7","6e1c3c0a1aa78dfbc5fd228632c3ba1daeefe96302f5b33308a7305516a3caee",40172,23,[(5824,5359,5358,5326),(5825,5377,5376,5321),(5826,5403,5402,5331)]),
 ("9fa09aa2686798e8a8626e6d6eb42a877b8d8c3d2350326f62efafd3878ad5b0","c2b7a428c660c440748a82d01eba3e4c097e0f3766d2aa3c55be55a826665940",46920,23,[(6820,6393,6392,6316),(6821,6334,6333,6302),(6822,6375,6374,6346)]),
 ("2f2e565bf0ad9f69b5e4813a04b799eb60640d71bc67808585d0f747a6d7a2a0","d915e9c78392807f6ef48bc9e1e6eb2c12c2835974224b7566a311ed4aaf4a82",4036,19,[(222,109,108,84),(223,118,117,90),(224,127,126,93)]),
];
pub(crate) fn known_size(n:usize)->bool{SITES.iter().any(|s|s.2==n)}
fn patch(t:&str,meta:usize,sites:&[(usize,u32,u32,u32);3])->Result<String,String>{
 if t.contains("sph_")||t.contains("@dx.op.legacyF32ToF16("){return Err("symbol collision".into())}
 let mut lines=t.lines().map(str::to_owned).collect::<Vec<_>>();
 let meta_prefix=format!("!{meta} = !{{!");let line=lines.iter().position(|l|l.starts_with(&meta_prefix)).ok_or("missing single original MRT")?;
 let orig=lines[line].strip_prefix(&meta_prefix).and_then(|z|z.strip_suffix('}')).and_then(|z|z.parse::<usize>().ok()).ok_or("not exactly one original MRT")?;
 let highest=lines.iter().filter_map(|l|l.strip_prefix('!')?.split_once(" = !{")?.0.parse::<usize>().ok()).max().ok_or("no metadata")?;
 let prefix=format!("!{orig} = !{{i32 0, !\"SV_Target\", i8 9, i8 16, !");
 let def=lines.iter().find_map(|z|z.strip_prefix(&prefix)).ok_or("wrong original MRT metadata")?;
 let (_,tail)=def.split_once(", i8 0, i32 1, i8 4, i32 0, i8 0, ").ok_or("bad original packing")?;
 let extra=format!("!{} = !{{i32 1, !\"SV_Target\", i8 9, i8 16, !{}, i8 0, i32 1, i8 4, i32 1, i8 0, {}",highest+1,highest+2,tail);
 lines[line]=format!("!{meta} = !{{!{orig}, !{}}}",highest+1);
 lines.push(extra);lines.push(format!("!{} = !{{i32 1}}",highest+2));
 let mut out=String::new();
 for (i,l) in lines.iter().enumerate(){
  for (c,&(at,val,cond,base)) in sites.iter().enumerate().filter(|(_,v)|v.0==i){
   if !l.contains(&format!("@dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 {c}, float %{val})")){return Err(format!("missing genuine lane {c} at {at}"))}
   // Hold the actual chosen branch fixed; the only alternate is replacing its
   // authenticated multiplicative factor by 1.0. Ignore NaNs/infinities/+0/-0.
   let pre=format!("sph_{c}");out+=&format!("  %{pre}b = select i1 %{cond}, float %{val}, float %{base}\n");
   for (suffix,v) in [("a",format!("%{val}")),("b",format!("%{pre}b"))]{
    out+=&format!("  %{pre}{suffix}h = call i32 @dx.op.legacyF32ToF16(i32 130, float {v})\n  %{pre}{suffix}m = and i32 %{pre}{suffix}h, 32767\n  %{pre}{suffix}f = icmp ult i32 %{pre}{suffix}m, 31744\n");
   }
   out+=&format!("  %{pre}both = and i1 %{pre}af, %{pre}bf\n  %{pre}nzbit = or i32 %{pre}am, %{pre}bm\n  %{pre}nz = icmp ne i32 %{pre}nzbit, 0\n  %{pre}diff = icmp ne i32 %{pre}ah, %{pre}bh\n  %{pre}d = and i1 %{pre}diff, %{pre}nz\n  %{pre}hit = and i1 %{pre}d, %{pre}both\n  %{pre}out = uitofp i1 %{pre}hit to float\n  call void @dx.op.storeOutput.f32(i32 5, i32 1, i32 0, i8 {c}, float %{pre}out)\n");
   if c==2{out+="  call void @dx.op.storeOutput.f32(i32 5, i32 1, i32 0, i8 3, float 1.000000e+00)\n";}
  }
  if l.starts_with("declare ")&&!out.contains("declare i32 @dx.op.legacyF32ToF16("){out+="declare i32 @dx.op.legacyF32ToF16(i32, float)\n";}
  out.push_str(l);out.push('\n');
 }
 if out.matches("float %sph_").count()<3{return Err("incomplete private MRT".into())}
 Ok(out)
}
pub(crate) fn generate(src:&[u8])->Result<Vec<u8>,String>{
 let sha=blake3::hash(src).to_hex();let (_,text,n,sig,sites)=SITES.iter().find(|r|r.0==sha.as_str()&&r.2==src.len()).ok_or("unknown exact PS")?;
     let compiler=Library::open("dxcompiler.dll")?;let signer=Library::open("dxil.dll")?;
    let c:IDxcCompiler3=compiler.interface(&CLSID_DxcCompiler)?;
    let lib:IDxcLibrary=compiler.interface(&CLSID_DxcLibrary)?;
    let a:IDxcAssembler=compiler.interface(&CLSID_DxcAssembler)?;
    let v:IDxcValidator=signer.interface(&CLSID_DxcValidator)?;
    let dis=|code:&[u8]|->Result<String,String>{
        let buf=DxcBuffer{Ptr:code.as_ptr().cast(),Size:code.len(),Encoding:0};
        let r:IDxcResult=unsafe{c.Disassemble(&buf)}.map_err(|e|e.to_string())?;
        let b=result(&r)?;Ok(std::str::from_utf8(bytes(&b)?).map_err(|_|"motion: SDK text encoding")?.trim_end_matches('\0').to_owned())
    };
    let assemble=|s:&str|->Result<Vec<u8>,String>{
        let b=unsafe{lib.CreateBlobWithEncodingOnHeapCopy(s.as_ptr().cast(),u32::try_from(s.len()).map_err(|_|"motion: text size")?,DXC_CP_UTF8)}.map_err(|e|e.to_string())?;
        let r=unsafe{a.AssembleToContainer(&b)}.map_err(|e|e.to_string())?;let code=result(&r)?;
        let r=unsafe{v.Validate(&code,0)}.map_err(|e|e.to_string())?;let signed=result(&r)?;Ok(bytes(&signed)?.to_vec())
    };

 let t=dis(src)?;if !hash(t.as_bytes(),text){return Err("unverified SDK or original host".into())}
 let p=patch(&t,*sig,sites)?;let o=assemble(&p)?;let z=dis(&o)?;
 let outs=|t:&str,k:usize|t.lines().filter(|s|s.contains(&format!("call void @dx.op.storeOutput.f32(i32 5, i32 {k},"))).count();
 if outs(&t,0)!=outs(&z,0)||outs(&z,1)!=4||*n==0{return Err("signed MRT interface changed".into())}
 Ok(o)
}
#[cfg(test)]mod tests{use super::*;
 #[test]fn r14s_gain_unknown_ps_rejected_before_sdk(){assert!(generate(b"no unpinned variant").is_err());}
 #[test]fn r14s_gain_exact_cached_originals_make_signed_additional_mrt(){
  let Some(list)=std::env::var_os("VICTORY_S_PHOTO_FIXTURE_LIST")else{return};
  let mut tested=0;for path in std::fs::read_to_string(list).unwrap().lines(){let v=std::fs::read(path).unwrap();let off=match &v[..4]{b"VSH1"=>12,b"VSH2"=>16,_=>panic!("bad cache layout")};let n=u32::from_le_bytes(v[off-4..off].try_into().unwrap())as usize;
  if let Err(e)=generate(&v[off..off+n]){panic!("signed original {}: {}",tested,e)}tested+=1}
  assert_eq!(tested,SITES.len());
 }
}
