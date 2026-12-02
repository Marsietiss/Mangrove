//! Use the known compiler + validator together for the private native SR shader variants.
use std::{
    ffi::c_void,
    fs,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::OnceLock,
};
use windows::core::{GUID, HRESULT, Interface, w};
use windows::Win32::Graphics::Direct3D::Dxc::*;
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::*,
};

pub(crate) struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0); }
    }
}
impl Library {
    pub(crate) fn open(file: &str) -> Result<Self, String> {
        Self::open_path(&path(file, false)?)
    }
    fn open_path(path: &Path) -> Result<Self, String> {
        let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let module = unsafe {
            LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
        };
        if module.is_null() {
            Err(format!("DXC could not load {}: {}", path.display(), std::io::Error::last_os_error()))
        } else {
            Ok(Self(module))
        }
    }
    pub(crate) fn interface<T: Interface>(&self, class: &GUID) -> Result<T, String> {
        type Create = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
        let f = unsafe { GetProcAddress(self.0, c"DxcCreateInstance".as_ptr().cast()) }
            .ok_or("missing DxcCreateInstance")?;
        let f: Create = unsafe { std::mem::transmute(f) };
        let mut p = std::ptr::null_mut();
        unsafe { f(class, &T::IID, &mut p) }.ok().map_err(|e| e.to_string())?;
        if p.is_null() { return Err("null DXC interface".into()); }
        Ok(unsafe { T::from_raw(p) })
    }
}

pub(crate) fn blob_bytes(b: &IDxcBlob) -> Result<&[u8], String> {
    let (p, n) = unsafe { (b.GetBufferPointer(), b.GetBufferSize()) };
    if p.is_null() || n == 0 || n > 16 * 1024 * 1024 { return Err("DXC blob bounds".into()); }
    Ok(unsafe { std::slice::from_raw_parts(p.cast(), n) })
}

/// Only the renderer-authored finish program, with no external includes or file output.
pub(crate) fn compile_finish(source: &'static [u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let package = packaged_pair()?.ok_or("no app-local dxc-runtime directory beside the renderer")?;
    let compiler = Library::open_path(&package.join("dxcompiler.dll"))?;
    let signer = Library::open_path(&package.join("dxil.dll"))?;
    let c: IDxcCompiler3 = compiler.interface(&CLSID_DxcCompiler)?;
    let v: IDxcValidator = signer.interface(&CLSID_DxcValidator)?;
    let buffer = DxcBuffer { Ptr: source.as_ptr().cast(), Size: source.len(), Encoding: DXC_CP_UTF8.0 };
    let args = [w!("-T"), w!("ps_6_0"), w!("-E"), w!("ps"),
        w!("-Frs"), w!("native_sr_finish.rsig")];
    let r: IDxcResult = unsafe { c.Compile(&buffer, Some(&args), None::<&IDxcIncludeHandler>) }
        .map_err(|e| e.to_string())?;
    let status = unsafe { r.GetStatus() }.map_err(|e| e.to_string())?;
    if status.is_err() {
        let error = unsafe { r.GetErrorBuffer() }.ok();
        let error = error.as_ref().and_then(|b| blob_bytes(b).ok()).map(String::from_utf8_lossy);
        return Err(format!("finish shader rejected ({status:?}): {}", error.as_deref().unwrap_or("no DXC details")));
    }
    let code = unsafe { r.GetResult() }.map_err(|e| e.to_string())?;
    let signed = unsafe { v.Validate(&code, 0) }.map_err(|e| e.to_string())?;
    unsafe { signed.GetStatus() }.map_err(|e| e.to_string())?.ok().map_err(|e| e.to_string())?;
    let image = unsafe { signed.GetResult() }.map_err(|e| e.to_string())?;
    let mut root = None::<IDxcBlob>;
    unsafe { r.GetOutput(DXC_OUT_ROOT_SIGNATURE, std::ptr::null_mut(), &mut root) }
        .map_err(|e| e.to_string())?;
    Ok((blob_bytes(&image)?.to_vec(), blob_bytes(&root.ok_or("missing paired root signature")?)?.to_vec()))
}

// Microsoft DirectX Shader Compiler v1.9.2602 Windows x64 release archive.
const PINS: &[(&str, &str)] = &[
    (
        "dxcompiler.dll",
        "bbd69cedc67ff7c3a0080b11196ab9e2c0b89fc327064a00cb90c71c672c31e0",
    ),
    (
        "dxil.dll",
        "894d3990d7458b17dabe8b6026899b4bbc1721c163fd323f66d43e5c612a8a4e",
    ),
];
const REPARSE_POINT: u32 = 0x400;

fn local_pair(package: &Path, pins: &[(&str, &str)]) -> Result<Option<PathBuf>, String> {
    let m = match fs::symlink_metadata(package) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect private DXC directory: {e}")),
    };
    if !m.is_dir() || m.file_attributes() & REPARSE_POINT != 0 {
        return Err("private DXC directory is not an ordinary directory".into());
    }
    for &(name, expected) in pins {
        let file = package.join(name);
        let m = fs::symlink_metadata(&file)
            .map_err(|e| format!("private DXC pair is incomplete ({name}): {e}"))?;
        if !m.is_file() || m.file_attributes() & REPARSE_POINT != 0 || m.len() > 32 * 1024 * 1024 {
            return Err(format!(
                "private DXC {name} is not an ordinary DLL of the expected size"
            ));
        }
        let bytes =
            fs::read(&file).map_err(|e| format!("could not read private DXC {name}: {e}"))?;
        if blake3::hash(&bytes).to_hex().as_str() != expected {
            return Err(format!(
                "private DXC {name} does not match the verified Microsoft build"
            ));
        }
    }
    Ok(Some(package.to_path_buf()))
}

fn packaged_pair() -> Result<Option<&'static Path>, String> {
    static LOCAL: OnceLock<Result<Option<PathBuf>, String>> = OnceLock::new();
    Ok(LOCAL
        .get_or_init(|| {
            let exe = std::env::current_exe()
                .map_err(|e| format!("cannot identify renderer for private DXC: {e}"))?;
            let dst = exe
                .parent()
                .ok_or("no renderer directory")?
                .join("dxc-runtime");
            let pair = local_pair(&dst, PINS)?;
            if let Some(d) = &pair {
                tracing::info!(target:"victory_gpu::streamline", directory=%d.display(),
            version="1.9.2602.17","validated the private Microsoft DXC compiler and DXIL validator")
            }
            Ok(pair)
        })
        .as_ref()
        .map_err(Clone::clone)?
        .as_deref())
}

pub(crate) fn path(file: &str, sdk_redist: bool) -> Result<PathBuf, String> {
    if !PINS.iter().any(|x| x.0 == file) {
        return Err("unknown DXC library".into());
    }
    if let Some(package) = packaged_pair()? {
        return Ok(package.join(file));
    }
    // Retain legacy installed SDK discovery when no package was provided.
    // DXC is never loaded from a title path, cwd, PATH or an environment-supplied path.
    let kit = Path::new(r"C:\Program Files (x86)\Windows Kits\10");
    let path = kit.join(r"bin\10.0.26100.0\x64").join(file);
    if sdk_redist && file == "dxil.dll" && !path.exists() {
        Ok(kit.join(r"Redist\D3D\x64").join(file))
    } else {
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Top(PathBuf);
    impl Top {
        fn new() -> Self {
            let n = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir().join(format!("mangrove-dxc-{}-{n}", std::process::id()));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Top {
        fn drop(&mut self) {
            for n in ["dxcompiler.dll", "dxil.dll"] {
                let _ = fs::remove_file(self.0.join("dxc-runtime").join(n));
            }
            let _ = fs::remove_dir(self.0.join("dxc-runtime"));
            let _ = fs::remove_dir(&self.0);
        }
    }
    #[test]
    fn complete_packaged_pair_is_used_but_partial_or_modified_pair_refuses() {
        let top = Top::new();
        let pkg = top.0.join("dxc-runtime");
        let compiler = blake3::hash(b"official compiler").to_hex().to_string();
        let validator = blake3::hash(b"official validator").to_hex().to_string();
        let pins = [
            ("dxcompiler.dll", compiler.as_str()),
            ("dxil.dll", validator.as_str()),
        ];
        assert_eq!(local_pair(&pkg, &pins), Ok(None));
        fs::create_dir(&pkg).unwrap();
        fs::write(pkg.join("dxcompiler.dll"), b"official compiler").unwrap();
        assert!(
            local_pair(&pkg, &pins).is_err(),
            "using half a pair must not fall back"
        );
        fs::write(pkg.join("dxil.dll"), b"official validator").unwrap();
        assert_eq!(local_pair(&pkg, &pins), Ok(Some(pkg.clone())));
        fs::write(pkg.join("dxil.dll"), b"wrong validator").unwrap();
        assert!(
            local_pair(&pkg, &pins).is_err(),
            "changed file must be rejected"
        );
    }
}
