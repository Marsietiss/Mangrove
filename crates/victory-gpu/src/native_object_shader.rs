use std::{ffi::c_void, os::windows::ffi::OsStrExt};
use windows::core::{GUID, HRESULT, Interface};
use windows::Win32::Graphics::Direct3D::Dxc::*;
use windows_sys::Win32::{Foundation::{HMODULE,FreeLibrary},System::LibraryLoader::*};

#[path="native_object_read_projection.rs"]mod projection;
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

const INSERT:&[(usize,&str)]=&[
(117,r###"  %objSlot = extractvalue %dx.types.CBufRet.i32 %8, 3
  %objHeap = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 %objSlot, i1 false, i1 false)
  %objHandle = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %objHeap, %dx.types.ResourceProperties { i32 4107, i32 0 })
  %objGroup = shl i32 %4, 7
  %objOrdinal = add i32 %objGroup, %1
  %objAddr0 = shl i32 %objOrdinal, 6
  %objAddr16 = add i32 %objAddr0, 16
  %objAddr32 = add i32 %objAddr0, 32
  %objAddr48 = add i32 %objAddr0, 48
  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr32, i32 undef, i32 0, i32 0, i32 0, i32 1, i8 15, i32 4)
"###),
(250,r###"  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr48, i32 undef, i32 %127, i32 %133, i32 %113, i32 2, i8 15, i32 4)
"###),
(2283,r###"  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr32, i32 undef, i32 %2127, i32 %2128, i32 %2129, i32 1, i8 15, i32 4)
"###),
(2318,r###"  call void @dx.op.rawBufferStore.i32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr32, i32 undef, i32 %2157, i32 %2158, i32 %2159, i32 1, i8 15, i32 4)
"###),
(2383,r###"  call void @dx.op.rawBufferStore.f32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr16, i32 undef, float %2188, float %2189, float %2190, float %2191, i8 15, i32 4)
"###),
(2391,r###"  call void @dx.op.rawBufferStore.f32(i32 140, %dx.types.Handle %objHandle, i32 %objAddr0, i32 undef, float %2192, float %2193, float %2194, float %2195, i8 15, i32 4)
"###),
(2428,r###"declare void @dx.op.rawBufferStore.i32(i32, %dx.types.Handle, i32, i32, i32, i32, i32, i32, i8, i32) nounwind
declare void @dx.op.rawBufferStore.f32(i32, %dx.types.Handle, i32, i32, float, float, float, float, i8, i32) nounwind
"###),
];
pub(super) fn generate(src:&[u8])->Result<Vec<u8>,String>{ if src.len()!=19725 || !hash(src,"81d7e25e420958f15fdfc3223629ee1dc4890f294fc0035db754eedbd633df7d"){return Err("unrecognized mesh host".into())}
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
let t=dis(src)?;if !hash(t.as_bytes(),"e2ba1a0d569b167f785b10470ef35b7ba7147f0dda3345da994955f313dcb0f2"){return Err("mesh SDK source text mismatch".into())}let mut out=String::new();for(i,l)in t.lines().enumerate(){for (_,s)in INSERT.iter().filter(|x|x.0==i){out.push_str(s)} out.push_str(l);out.push('\n');}if out.ends_with('\n'){out.pop();}
if !hash(out.as_bytes(),"a10032c579a1f9cc338a0497e8b94fad9dd08341b449731fe4f91b64a04b49b4"){return Err("mesh projection digest".into())}
 if super::source::on(){let v=projection::apply(&out);if !hash(v.as_bytes(),"ce6e2dc24ccd150532c477fc051c499dc36af3970540484e80c611903f1968c5"){return Err("mesh source projection mismatch".into())}let b=assemble(&v)?;if b.len()!=20813||!hash(dis(&b)?.as_bytes(),"0fbec4dfc44699b8ef1b71fdccc977f71620e37ca71f5288c2b1d3c99dee632b"){return Err("mesh source validation mismatch".into())}return Ok(b)} let b=assemble(&out)?;if b.len()!=18909 || !hash(dis(&b)?.as_bytes(),"557e6e85306f2abd7e2367473385895f2a5032af89e72187b52d255b64fcb480"){return Err("signed mesh observer differs from measured artifact".into())}Ok(b)}

#[cfg(test)]mod tests{use super::*;
 #[test]fn r14p_object_rust_sidecar_rejects_other_shader(){assert!(generate(b"not this mesh").is_err())}
 #[test]fn r14p_object_rust_sidecar_from_exact_cache_when_present(){
  let Some(path)=std::env::var_os("VICTORY_TEST_OBJECT_MESH_CACHE")else{return};
  let v=std::fs::read(path).unwrap();assert_eq!(&v[0..4],b"VSH2");assert_eq!(&v[12..16],&19725u32.to_le_bytes());
  let b=generate(&v[16..16+19725]).expect("actual compiled MS and official CPU validator");assert_eq!(b.len(),18909);
 }}
