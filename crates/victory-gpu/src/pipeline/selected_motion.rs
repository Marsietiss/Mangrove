//! Private selected-motion helper for one exact translated df11, built from its actual
//! renderer DXIL, using either the pinned packaged SDK pair or the installed SDK.
use std::{ffi::c_void, os::windows::ffi::OsStrExt};
use windows::core::{GUID, HRESULT, Interface};
use windows::Win32::Graphics::Direct3D::Dxc::*;
use windows_sys::Win32::{Foundation::{HMODULE,FreeLibrary},System::LibraryLoader::*};

const SOURCE: &str = "7e8c6766ff376821a38ec4a01a54772d316650b437c88b193330085afb32eac7";
const ASM: &str = "9cebe3cf518033f2552b2348a912d1ed7065622792d58853aa5d072cd4a69502";
const REF_IR: &str = "fe437d49556f8f69c46315fa586c4baa6fe04c1264db3f32eaa191ecd380f98a";
const REF_DXIL: &str = "703ce870b869b019bb703f28a23f02b6a96f0a00c214ec63a132300c135895ab";
pub(crate) const SELECTED_MOTION_BLAKE3:[u8;32]=[0x6b,0x7f,0xb7,0x87,0x90,0xa9,0x69,0x07,0xbf,0x54,0x52,0x3f,0x10,0xcb,0xde,0x7a,0x37,0xac,0xc6,0x58,0x9f,0x9d,0x35,0x36,0xb0,0x41,0x1b,0xbd,0x96,0x11,0xa8,0xeb];
fn hash(b:&[u8],pin:&str)->bool{blake3::hash(b).to_hex().as_str()==pin}

struct Library(HMODULE);
impl Drop for Library {fn drop(&mut self){unsafe{FreeLibrary(self.0);}}}
impl Library {
    fn open(file:&str)->Result<Self,String>{
        let path=crate::native_dxc_runtime::path(file,false)?;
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
fn project(txt:&str)->Result<String,String>{
    // Original store predicates/coordinates and exactly the two history-selected values;
    // preserve numeric instruction names, so the verified pairs remain the original SSA.
    let mut lines=Vec::new();let(mut stores,mut main,mut ann)=(0,0,0);
    for line in txt.lines(){
        let q=line.trim_start();
        if q.starts_with("%5126 = "){
            if !q.contains("i32 4098, i32 1033"){return Err("motion: storage annotation".into())}
            lines.push(line.replace("i32 1033","i32 521"));ann+=1;continue
        }
        if q.starts_with("call void @dx.op.textureStore."){
            stores+=1;
            let args=q.split_once('(').and_then(|x|x.1.split_once(')')).ok_or("motion: store syntax")?.0;
            let mut args:Vec<_>=args.split(',').map(str::trim).collect();
            if args.len()!=10{return Err("motion: store ABI".into())}
            if args[1]!="%dx.types.Handle %5126"{continue}
            if args[2]!="i32 %72"||args[3]!="i32 %23"{return Err("motion: coordinate site".into())}
            args[5..].copy_from_slice(&["float %1927","float %1939","float 0.000000e+00","float 0.000000e+00","i8 15"]);
            lines.push(format!("  call void @dx.op.textureStore.f32({})",args.join(", ")));main+=1;continue
        }
        lines.push(line.to_owned())
    }
    let s=lines.join("\n");
    if (stores,main,ann)!=(6,1,1)||!hash(s.as_bytes(),REF_IR){return Err("motion: pinned selection recipe mismatch".into())}
    Ok(s)
}
fn reg(line:&str)->Option<&str>{let v=line.trim_start().split_once(" = ")?.0;v.strip_prefix('%')?.parse::<u32>().ok()?;Some(v)}
fn operands(s:&str)->Vec<&str>{s.split(|c:char|!(c=='%'||c.is_ascii_alphanumeric()||c=='.')).filter(|v|v.strip_prefix('%').is_some_and(|x|x.parse::<u32>().is_ok())).collect()}

fn relocate(s:&str)->Result<String,String>{
    // Root b0 word 6 is already inside the declared eight dwords. Words 4/5 are
    // the ONLY title mappings and remain unmodified. Keep all actual CBV/SRV
    // indices (including late fills) intact, changing only the sole UAV handle.
    let mut first=false;let mut redirected=false;
    let mut out=Vec::new();
    for line in s.lines(){
        let reg=reg(line);let q=line.split(';').next().unwrap_or("").trim();
        if let Some(v)=reg{
            // Exact disassembly pin: %12 is the annotated root b0 handle, %13
            // is its sole row-1 load. Indices 4/5 remain the native table bases.
            if v=="%13" && !first && q.contains("@dx.op.cbufferLoadLegacy.i32(") && q.ends_with("%dx.types.Handle %12, i32 1)"){
                out.push(line.to_owned());
                out.push(format!("  %r14MotionSlot = extractvalue %dx.types.CBufRet.i32 {v}, 2"));first=true;continue
            }
            if v=="%5126"{
                let h=operands(q).get(1).copied().ok_or("motion: absent original heap handle")?;
                if !first||redirected||!q.contains("@dx.op.annotateHandle("){return Err("motion: private-index dominance or handle".into())}
                out.push("  %r14MotionHandle = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 %r14MotionSlot, i1 false, i1 false)".into());
                let arg=format!("%dx.types.Handle {h},");
                if q.matches(&arg).count()!=1{return Err("motion: ambiguous destination handle".into())}
                out.push(line.replacen(&arg,"%dx.types.Handle %r14MotionHandle,",1));redirected=true;continue
            }
        }
        out.push(line.to_owned());
    }
    if !redirected{return Err("motion: pinned root/destination not found".into())}
    Ok(out.join("\n"))
}
pub(super) fn generate(src:&victory_shader::emit::HostShader)->Result<Vec<u8>,String>{
    generate_role(src,false)
}
#[cfg(feature="diagnostics")]
pub(super) fn generate_tap(src:&victory_shader::emit::HostShader)->Result<Vec<u8>,String>{
    generate_role(src,true)
}
fn generate_role(src:&victory_shader::emit::HostShader,tap:bool)->Result<Vec<u8>,String>{
    use victory_shader::native::RootType;
    let mut words:Vec<_>=src.user_data.iter().map(|u|(u.index,u.slot,u.root==RootType::Table,u.dword)).collect();
    words.sort_unstable();
    if words!=[(4,0,true,0),(5,1,true,0)]||src.user_data_dwords()!=8||src.dxil.len()!=39568||!hash(&src.dxil,SOURCE){
        return Err("motion: not exact df11 host/ABI".into())
    }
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
    let txt=dis(&src.dxil)?;if !hash(txt.as_bytes(),ASM){return Err("motion: disassembly version mismatch".into())}
    let ir=project(&txt)?;
    let baseline=assemble(&ir)?;
    if baseline.len()!=34700||!hash(&baseline,REF_DXIL){return Err("motion: validated reference differs".into())}
    let ir=relocate(&ir)?;
    if !hash(ir.as_bytes(),"8d1aed58730c83385a0d7049cf93bfddd1fe97ada299f3a75492f4d8584940b8"){
        return Err("motion: private relocation IR mismatch".into())
    }
    let image=assemble(&ir)?;
    if image.len()!=34760 || blake3::hash(&image).as_bytes()!=&SELECTED_MOTION_BLAKE3{
        return Err("motion: private signed helper mismatch".into())
    }
    if !tap{return Ok(image)}
    // Compile-time offline SSA audit: the same select i1 controls both motion axes.
    // Substitute ONLY the sidecar store operands. Integer source texel locations
    // are exactly representable at this bound; no native resource or SDK tag changes.
    let old="float %1927, float %1939,";
    let mut lines=Vec::new();let mut changed=0;
    for line in ir.lines(){
        if line.trim_start().starts_with("call void @dx.op.textureStore.f32("){
            if line.matches(old).count()!=1{return Err("tap: unexpected private store".into())}
            for v in ["  %r14TapX = select i1 %1364, i32 %671, i32 %1123",
                      "  %r14TapY = select i1 %1364, i32 %673, i32 %1124",
                      "  %r14TapF1 = sitofp i32 %r14TapX to float",
                      "  %r14TapF2 = sitofp i32 %r14TapY to float"]{lines.push(v.to_string());}
            lines.push(line.replacen(old,"float %r14TapF1, float %r14TapF2,",1)); changed+=1;
        }else{lines.push(line.to_string());}
    }
    let ir=lines.join("\n");
    if changed!=1 || !hash(ir.as_bytes(),"7fdcbcbcf51e98bfc726b80e002f57195c507b32fd246e294b254135f3ffb1f9"){return Err("tap: different IR".into())}
    let out=assemble(&ir)?;
    if out.len()!=34816 || !hash(&out,"06777b75a0671c9957519dc534320ef99980cbe18b9f719bb9aec75a61fa3631"){return Err("tap: different validated program".into())}
    Ok(out)
}
