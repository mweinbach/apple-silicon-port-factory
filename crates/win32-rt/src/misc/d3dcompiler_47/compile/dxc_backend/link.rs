//! Native DXC library linking. These vtables use the *host* ABI (dxcapi.h),
//! including 32-bit wchar_t, and never cross into a guest COM interface.
use super::{
    com, ensure_dxbc_signed, load_dxc_lib, to_utf32_z, upgrade_target_profile, CompileOutcome,
    DxcBuffer, DxcLib, Guid, IDxcBlobVtbl, CLSID_DXC_COMPILER, DXC_LOCK, E_FAIL, HRESULT,
    IID_IDXC_COMPILER3, IID_IDXC_RESULT,
};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

const CLSID_LINKER: Guid = com::guid("ef6a8087-b0ea-4d56-9e45-d07e1a8b7806");
const IID_LINKER: Guid = com::guid("f1b5be2a-62dd-4327-a1c2-42ac1e1e78e6");
const CLSID_LIBRARY: Guid = com::guid("6245d6af-66e0-48fd-80b4-4d271796748c");
const IID_LIBRARY: Guid = com::guid("e5204dc7-d18c-4c3c-bdfb-851673980fe7");

type Object = *mut c_void;
type Out = *mut Object;
type Wide = *const i32;

#[repr(C)]
struct Unknown {
    query: usize,
    add: usize,
    release: unsafe extern "C" fn(Object) -> u32,
}

#[repr(C)]
struct Library {
    unknown: Unknown,
    set_malloc: usize,
    from_blob: usize,
    from_file: usize,
    pinned: unsafe extern "C" fn(Object, *const u8, u32, u32, Out) -> HRESULT,
}

#[repr(C)]
struct Linker {
    unknown: Unknown,
    register: unsafe extern "C" fn(Object, Wide, Object) -> HRESULT,
    link: unsafe extern "C" fn(
        Object,
        Wide,
        Wide,
        *const Wide,
        u32,
        *const Wide,
        u32,
        Out,
    ) -> HRESULT,
}

#[repr(C)]
struct Compiler {
    unknown: Unknown,
    compile: usize,
    disassemble: unsafe extern "C" fn(Object, *const DxcBuffer, *const Guid, Out) -> HRESULT,
}

#[repr(C)]
struct Operation {
    unknown: Unknown,
    status: unsafe extern "C" fn(Object, *mut HRESULT) -> HRESULT,
    result: unsafe extern "C" fn(Object, Out) -> HRESULT,
    errors: unsafe extern "C" fn(Object, Out) -> HRESULT,
}

struct Native<T> {
    ptr: Object,
    marker: std::marker::PhantomData<T>,
}

impl<T> Drop for Native<T> {
    fn drop(&mut self) {
        unsafe {
            let vt = &**self.ptr.cast::<*const Unknown>();
            (vt.release)(self.ptr);
        }
    }
}

impl<T> Native<T> {
    unsafe fn receive(api: &str, call: impl FnOnce(Out) -> HRESULT) -> Result<Self, String> {
        let mut ptr = null_mut();
        let status = call(&mut ptr);
        if ptr.is_null() {
            return Err(format!("{api} returned no interface ({status:#010x})"));
        }
        let value = Self {
            ptr,
            marker: std::marker::PhantomData,
        };
        if status < 0 {
            Err(format!("{api} failed ({status:#010x})"))
        } else {
            Ok(value)
        }
    }

    unsafe fn create(lib: &DxcLib, class: &Guid, iid: &Guid) -> Result<Self, String> {
        Self::receive("DxcCreateInstance", |out| {
            (lib.create_instance)(class, iid, out)
        })
    }

    unsafe fn vt(&self) -> &T {
        &**self.ptr.cast::<*const T>()
    }
}

impl Native<IDxcBlobVtbl> {
    unsafe fn bytes(&self) -> &[u8] {
        let table = self.vt();
        let data = (table.get_buffer_pointer)(self.ptr).cast::<u8>();
        let size = (table.get_buffer_size)(self.ptr);
        if data.is_null() || size == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(data, size)
        }
    }
}

impl Native<Operation> {
    unsafe fn finish(&self) -> Result<CompileOutcome, String> {
        let vt = self.vt();
        let mut status = E_FAIL;
        let hr = (vt.status)(self.ptr, &mut status);
        let diagnostics =
            Native::<IDxcBlobVtbl>::receive("GetErrorBuffer", |out| (vt.errors)(self.ptr, out))
                .map(|blob| {
                    String::from_utf8_lossy(blob.bytes())
                        .trim_end_matches('\0')
                        .to_string()
                })
                .unwrap_or_default();
        if hr < 0 || status < 0 {
            return Err(if diagnostics.is_empty() {
                format!("DXC library operation failed ({status:#010x})")
            } else {
                diagnostics
            });
        }
        let object =
            Native::<IDxcBlobVtbl>::receive("GetResult", |out| (vt.result)(self.ptr, out))?;
        let bytes = object.bytes();
        if bytes.is_empty() {
            return Err("DXC returned empty output".into());
        }
        Ok(CompileOutcome {
            bytecode: bytes.to_vec(),
            warnings: diagnostics,
        })
    }
}

fn backend() -> Result<&'static DxcLib, String> {
    if dxil_metal::precompiled::sealed() {
        return Err("Runtime DXC linking is disabled in this precompiled app".into());
    }
    load_dxc_lib().ok_or_else(|| "The DXC library linker is unavailable".into())
}

pub(crate) fn library_ir(bytes: &[u8]) -> Result<String, String> {
    let lib = backend()?;
    let _guard = DXC_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let input = DxcBuffer {
        ptr: bytes.as_ptr().cast(),
        size: bytes.len(),
        encoding: 0,
    };
    unsafe {
        let compiler = Native::<Compiler>::create(lib, &CLSID_DXC_COMPILER, &IID_IDXC_COMPILER3)?;
        let op = Native::<Operation>::receive("Disassemble", |out| {
            (compiler.vt().disassemble)(compiler.ptr, &input, &IID_IDXC_RESULT, out)
        })?;
        let bytes = op.finish()?.bytecode;
        Ok(String::from_utf8_lossy(&bytes)
            .trim_end_matches('\0')
            .to_string())
    }
}

pub(crate) fn link_libraries(
    inputs: &[&[u8]],
    entry: &str,
    target: &str,
) -> Result<CompileOutcome, String> {
    let lib = backend()?;
    let _guard = DXC_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let entry = to_utf32_z(entry);
    let profile = to_utf32_z(&upgrade_target_profile(target));
    let names: Vec<_> = (0..inputs.len())
        .map(|n| to_utf32_z(&format!("part{n}")))
        .collect();
    let pointers: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
    unsafe {
        let factory = Native::<Library>::create(lib, &CLSID_LIBRARY, &IID_LIBRARY)?;
        let mut blobs = Vec::with_capacity(inputs.len());
        let linker = Native::<Linker>::create(lib, &CLSID_LINKER, &IID_LINKER)?;
        for (bytes, name) in inputs.iter().zip(&pointers) {
            let size =
                u32::try_from(bytes.len()).map_err(|_| "Library exceeds DXC's size limit")?;
            let blob =
                Native::<IDxcBlobVtbl>::receive("CreateBlobWithEncodingFromPinned", |out| {
                    (factory.vt().pinned)(factory.ptr, bytes.as_ptr(), size, 0, out)
                })?;
            let hr = (linker.vt().register)(linker.ptr, *name, blob.ptr);
            if hr < 0 {
                return Err(format!("DXC rejected library {} ({hr:#010x})", blobs.len()));
            }
            blobs.push(blob);
        }
        let op = Native::<Operation>::receive("Link", |out| {
            (linker.vt().link)(
                linker.ptr,
                entry.as_ptr(),
                profile.as_ptr(),
                pointers.as_ptr(),
                pointers.len() as u32,
                null(),
                0,
                out,
            )
        })?;
        let mut outcome = op.finish()?;
        ensure_dxbc_signed(&mut outcome.bytecode);
        Ok(outcome)
    }
}

const CLSID_ASSEMBLER: Guid = com::guid("d728db68-f903-4f80-94cd-dccf76ec7151");
const IID_ASSEMBLER: Guid = com::guid("091f7a26-1c1f-4948-904b-e6e3a8a771d5");
#[repr(C)]
struct Assembler {
    unknown: Unknown,
    assemble: unsafe extern "C" fn(Object, Object, Out) -> HRESULT,
}

pub(crate) fn assemble_library(mut ir: String) -> Result<Vec<u8>, String> {
    let lib = backend()?;
    let _guard = DXC_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let size = u32::try_from(ir.len()).map_err(|_| "Library exceeds DXC's size limit")?;
    ir.push('\0');
    unsafe {
        let factory = Native::<Library>::create(lib, &CLSID_LIBRARY, &IID_LIBRARY)?;
        let blob = Native::<IDxcBlobVtbl>::receive("CreateBlobWithEncodingFromPinned", |out| {
            (factory.vt().pinned)(factory.ptr, ir.as_ptr(), size, super::DXC_CP_UTF8, out)
        })?;
        let assembler = Native::<Assembler>::create(lib, &CLSID_ASSEMBLER, &IID_ASSEMBLER)?;
        let op = Native::<Operation>::receive("AssembleToContainer", |out| {
            (assembler.vt().assemble)(assembler.ptr, blob.ptr, out)
        })?;
        let mut result = op.finish()?.bytecode;
        ensure_dxbc_signed(&mut result);
        Ok(result)
    }
}
