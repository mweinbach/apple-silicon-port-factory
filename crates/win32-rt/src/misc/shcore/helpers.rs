//! Verified SHCORE ordinal-only helpers:
//! - #106 `StreamCopyTo`
//! - #109 `SHCreateStreamOnModuleResourceW`
//! - #110 `SHCreateStreamOnDllResourceW`
//! - #141 `IUnknown_RemoveBackReferences`
//! - #152 `SHUnicodeToAnsiCPAlloc`
//! - #153 `SHAnsiToUnicodeCPAlloc`
//!
//! Contracts verified from Microsoft SDK (`mmos/wpcoreutil.h` `StreamCopyTo`,
//! `objidl.h` `IStream::CopyTo`, `shobjidl_core.h` `IObjectWithBackReferences`,
//! `libloaderapi.h`, `stringapiset.h`, `combaseapi.h`), Airesoft Undocumented
//! Windows Functions, and Geoff Chappell's SHLWAPI -> SHCORE ordinal forwarding
//! tables.

use crate::com::{com_call_qi, com_call_release, com_call_slot, guid, Guid};
use crate::kernel32::{module, string as nls};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::shell32::{accessible, checked_units};
use crate::misc::shlwapi::SHCreateMemStream;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::teb;
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null, null_mut};

const IID_IOBJECT_WITH_BACK_REFERENCES: Guid = guid("321a6a6a-d61f-4bf3-97ae-14be2986bb36");
const CP_WINUNICODE: u32 = 1200;
const STG_E_WRITEFAULT: HRESULT = 0x8003_001du32 as i32;

fn win32_error(code: u32) -> HRESULT {
    match code as i32 {
        0 => E_FAIL,
        hr if hr < 0 => hr,
        _ => (0x8007_0000 | (code & 0xffff)) as HRESULT,
    }
}

unsafe fn valid_vtable(obj: LPVOID, slot: usize) -> bool {
    let table_ptr = obj.cast::<*const usize>();
    if !accessible(table_ptr, 1, false) {
        return false;
    }
    let table = table_ptr.read_unaligned();
    accessible(table, slot + 1, false) && table.add(slot).read_unaligned() != 0
}

unsafe fn check_stream_slot(obj: LPVOID, slot: usize) -> Result<(), HRESULT> {
    let table_ptr = obj.cast::<*const usize>();
    if !accessible(table_ptr, 1, false) {
        return Err(E_POINTER);
    }
    let table = table_ptr.read_unaligned();
    if !accessible(table, slot + 1, false) {
        return Err(E_POINTER);
    }
    if table.add(slot).read_unaligned() == 0 {
        return Err(E_NOTIMPL);
    }
    Ok(())
}

/// SHCORE #106 (`StreamCopyTo`).
/// Generic `IStream::CopyTo` helper declared in Microsoft Windows 10 SDK
/// `mmos/wpcoreutil.h` and matching COM `objidl.h` `IStream::CopyTo`.
/// Copies up to `cb` bytes via `ISequentialStream::Read` (slot 3) and
/// `ISequentialStream::Write` (slot 4) without invoking `IStream::CopyTo`
/// (slot 7), so stream implementations can delegate directly to it.
pub(super) unsafe extern "win64" fn StreamCopyTo(
    from: LPVOID,
    to: LPVOID,
    cb: u64,
    pcb_read: *mut u64,
    pcb_written: *mut u64,
) -> HRESULT {
    if (!pcb_read.is_null() && !accessible(pcb_read, 1, true))
        || (!pcb_written.is_null() && !accessible(pcb_written, 1, true))
    {
        return E_POINTER;
    }
    if !pcb_read.is_null() {
        pcb_read.write_unaligned(0);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(0);
    }
    if let Err(hr) = check_stream_slot(from, 3).and_then(|()| check_stream_slot(to, 4)) {
        return hr;
    }

    let mut buf = [0u8; 4096];
    let mut remaining = cb;
    let mut total_read = 0u64;
    let mut total_written = 0u64;
    let mut result = S_OK;

    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as u32;
        let mut got = 0u32;
        let read_hr = com_call_slot(
            from,
            3,
            buf.as_mut_ptr() as u64,
            want as u64,
            (&raw mut got) as u64,
        );
        if read_hr < 0 {
            result = read_hr;
            break;
        }
        let got = got.min(want);
        if got == 0 {
            break;
        }
        total_read += u64::from(got);

        let mut offset = 0u32;
        while offset < got {
            let chunk = got - offset;
            let mut sent = 0u32;
            let write_hr = com_call_slot(
                to,
                4,
                buf.as_ptr().add(offset as usize) as u64,
                chunk as u64,
                (&raw mut sent) as u64,
            );
            let sent = sent.min(chunk);
            if write_hr < 0 {
                total_written += u64::from(sent);
                result = write_hr;
                break;
            }
            if sent == 0 {
                result = STG_E_WRITEFAULT;
                break;
            }
            offset += sent;
            total_written += u64::from(sent);
        }
        if result < 0 {
            break;
        }
        remaining -= u64::from(got);
        if read_hr == S_FALSE && got < want {
            break;
        }
    }

    if !pcb_read.is_null() {
        pcb_read.write_unaligned(total_read);
    }
    if !pcb_written.is_null() {
        pcb_written.write_unaligned(total_written);
    }
    result
}

/// SHCORE #109 (SHLWAPI #628 on Vista+).
/// Copy a PE resource from a loaded module into a standalone memory `IStream`.
pub(super) unsafe extern "win64" fn SHCreateStreamOnModuleResourceW(
    hmodule: HMODULE,
    name: LPCWSTR,
    res_type: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if name.is_null() || res_type.is_null() {
        return E_INVALIDARG;
    }
    teb::set_last_error(0);
    let hrsrc = module::FindResourceW(hmodule, name, res_type);
    if hrsrc.is_null() {
        return win32_error(teb::last_error());
    }
    let hglob = module::LoadResource(hmodule, hrsrc);
    if hglob.is_null() {
        return win32_error(teb::last_error());
    }
    let size = module::SizeofResource(hmodule, hrsrc);
    let data = module::LockResource(hglob);
    if size != 0 && data.is_null() {
        return E_FAIL;
    }
    let stream = SHCreateMemStream(if size == 0 { null() } else { data.cast() }, size);
    if stream.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(stream);
    S_OK
}

/// SHCORE #110 (SHLWAPI #627 on Vista+).
/// Load `module_path` as a data file, copy the requested PE resource into a
/// standalone memory `IStream`, and immediately release the module mapping.
pub(super) unsafe extern "win64" fn SHCreateStreamOnDllResourceW(
    module_path: LPCWSTR,
    name: LPCWSTR,
    res_type: LPCWSTR,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if module_path.is_null() || name.is_null() || res_type.is_null() {
        return E_INVALIDARG;
    }
    match checked_units(module_path, DEFAULT_MAX_STR_LEN) {
        Ok(units) if !units.is_empty() && units.len() < DEFAULT_MAX_STR_LEN => {}
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        _ => return E_INVALIDARG,
    }
    if crate::try_loader().is_none() {
        teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return win32_error(err::ERROR_MOD_NOT_FOUND);
    }
    teb::set_last_error(0);
    let hmod = module::LoadLibraryExW(module_path, null_mut(), module::LOAD_LIBRARY_AS_DATAFILE);
    if hmod.is_null() {
        return win32_error(teb::last_error());
    }
    let hr = SHCreateStreamOnModuleResourceW(hmod, name, res_type, out);
    module::FreeLibrary(hmod);
    hr
}

/// SHCORE #141 (SHLWAPI #611 on Vista+).
/// Query `punk` for `IObjectWithBackReferences` (`{321a6a6a-d61f-4bf3-97ae-14be2986bb36}`)
/// and invoke `RemoveBackReferences()`. Returns `S_OK` when `punk` is null or
/// does not implement `IObjectWithBackReferences`.
pub(super) unsafe extern "win64" fn IUnknown_RemoveBackReferences(punk: LPVOID) -> HRESULT {
    if punk.is_null() {
        return S_OK;
    }
    if !valid_vtable(punk, 0) {
        return E_POINTER;
    }
    let mut back_refs = null_mut();
    let hr = com_call_qi(punk, &IID_IOBJECT_WITH_BACK_REFERENCES, &mut back_refs);
    if hr < 0 {
        return if hr == E_NOINTERFACE { S_OK } else { hr };
    }
    if back_refs.is_null() {
        return S_OK;
    }
    if !valid_vtable(back_refs, 3) {
        if valid_vtable(back_refs, 2) {
            com_call_release(back_refs);
        }
        return E_POINTER;
    }
    let result = com_call_slot(back_refs, 3, 0, 0, 0);
    if valid_vtable(back_refs, 2) {
        com_call_release(back_refs);
    }
    result
}

/// SHCORE #152 (SHLWAPI #599 on Win7+).
/// Convert a UTF-16 string to a `CoTaskMemAlloc`-owned narrow string using `cp`.
pub(super) unsafe extern "win64" fn SHUnicodeToAnsiCPAlloc(
    cp: u32,
    src: LPCWSTR,
    out: *mut LPSTR,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if src.is_null() {
        return E_INVALIDARG;
    }
    let units = match checked_units(src, DEFAULT_MAX_STR_LEN) {
        Ok(units) if units.len() < DEFAULT_MAX_STR_LEN => units,
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        _ => return E_INVALIDARG,
    };
    let effective_cp = if cp == CP_WINUNICODE { nls::CP_UTF8 } else { cp };
    let bytes = match nls::wide_to_mb(effective_cp, 0, &units, None) {
        Ok((bytes, _)) => bytes,
        Err(code) => return win32_error(code),
    };
    let buf = CoTaskMemAlloc(bytes.len() + 1).cast::<u8>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    if !bytes.is_empty() {
        copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    buf.add(bytes.len()).write_unaligned(0);
    out.write_unaligned(buf);
    S_OK
}

/// SHCORE #153 (SHLWAPI #600 on Win7+).
/// Convert a narrow string to a `CoTaskMemAlloc`-owned UTF-16 string using `cp`.
pub(super) unsafe extern "win64" fn SHAnsiToUnicodeCPAlloc(
    cp: u32,
    src: LPCSTR,
    out: *mut LPWSTR,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if src.is_null() {
        return E_INVALIDARG;
    }
    let bytes = match checked_units(src, DEFAULT_MAX_STR_LEN) {
        Ok(bytes) if bytes.len() < DEFAULT_MAX_STR_LEN => bytes,
        Err(err::ERROR_NOACCESS) => return E_POINTER,
        _ => return E_INVALIDARG,
    };
    let units = match nls::mb_to_wide(cp, 0, &bytes) {
        Ok(units) => units,
        Err(code) => return win32_error(code),
    };
    let Some(alloc_bytes) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return E_OUTOFMEMORY;
    };
    let buf = CoTaskMemAlloc(alloc_bytes).cast::<u16>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    if !units.is_empty() {
        copy_nonoverlapping(units.as_ptr(), buf, units.len());
    }
    buf.add(units.len()).write_unaligned(0);
    out.write_unaligned(buf);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{self, ComObj, ComPtr};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::misc::shcore::{IStream_Read, IStream_Size};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;

    #[repr(align(4))]
    struct SyntheticPe([u8; 1024]);

    fn synthetic_pe_with_rcdata(res_id: u16, payload: &[u8]) -> Box<SyntheticPe> {
        // Minimal 4-byte aligned PE64 image with an in-memory .rsrc directory
        // containing RT_RCDATA (10) -> res_id -> lang 0x0409 -> payload.
        let rsrc_rva: usize = 0x200;
        let data_rva: usize = rsrc_rva + 0x100;
        let total_size = 1024usize;
        assert!(data_rva + payload.len() <= total_size);
        let mut pe = Box::new(SyntheticPe([0u8; 1024]));
        let img = &mut pe.0;

        // DOS header
        img[0..2].copy_from_slice(&0x5a4du16.to_le_bytes());
        img[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        // NT signature + COFF header
        let nt = 0x80;
        img[nt..nt + 4].copy_from_slice(&0x4550u32.to_le_bytes());
        img[nt + 20..nt + 22].copy_from_slice(&0xf0u16.to_le_bytes()); // SizeOfOptionalHeader

        // Optional header (PE32+)
        let opt = nt + 24;
        img[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        img[opt + 56..opt + 60].copy_from_slice(&(total_size as u32).to_le_bytes()); // SizeOfImage
        img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
        // DataDirectory[2] = Resource Table at opt + 128
        img[opt + 128..opt + 132].copy_from_slice(&(rsrc_rva as u32).to_le_bytes());
        img[opt + 132..opt + 136].copy_from_slice(&((total_size - rsrc_rva) as u32).to_le_bytes());

        let w16 = |buf: &mut [u8], off: usize, v: u16| buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        let w32 = |buf: &mut [u8], off: usize, v: u32| buf[off..off + 4].copy_from_slice(&v.to_le_bytes());

        // Level 0 (Type directory) at rsrc + 0x00: 1 ID entry (RT_RCDATA = 10) -> dir at 0x20
        w16(img, rsrc_rva + 14, 1);
        w32(img, rsrc_rva + 16, 10);
        w32(img, rsrc_rva + 20, 0x8000_0000 | 0x20);

        // Level 1 (Name directory) at rsrc + 0x20: 1 ID entry (res_id) -> dir at 0x40
        w16(img, rsrc_rva + 0x20 + 14, 1);
        w32(img, rsrc_rva + 0x20 + 16, u32::from(res_id));
        w32(img, rsrc_rva + 0x20 + 20, 0x8000_0000 | 0x40);

        // Level 2 (Language directory) at rsrc + 0x40: 1 ID entry (0x0409) -> data entry at 0x60
        w16(img, rsrc_rva + 0x40 + 14, 1);
        w32(img, rsrc_rva + 0x40 + 16, 0x0409);
        w32(img, rsrc_rva + 0x40 + 20, 0x60);

        // IMAGE_RESOURCE_DATA_ENTRY at rsrc + 0x60
        w32(img, rsrc_rva + 0x60, data_rva as u32);
        w32(img, rsrc_rva + 0x64, payload.len() as u32);

        img[data_rva..data_rva + payload.len()].copy_from_slice(payload);
        pe
    }

    struct BackRefTarget {
        calls: AtomicU32,
        hr: HRESULT,
    }

    unsafe extern "win64" fn back_ref_qi(
        this: *mut ComObj<BackRefTarget>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        com::qi_helper(this, iid, out, &[IID_IOBJECT_WITH_BACK_REFERENCES])
    }

    unsafe extern "win64" fn back_ref_remove(this: *mut ComObj<BackRefTarget>) -> HRESULT {
        let inner = ComObj::inner(this);
        inner.calls.fetch_add(1, Ordering::SeqCst);
        inner.hr
    }

    fn back_ref_vtable() -> *const usize {
        static VT: OnceLock<[usize; 4]> = OnceLock::new();
        com::register_vtable_once(&VT, || {
            [
                back_ref_qi as *const () as usize,
                com::com_add_ref::<BackRefTarget> as *const () as usize,
                com::com_release::<BackRefTarget> as *const () as usize,
                back_ref_remove as *const () as usize,
            ]
        })
    }

    struct PlainObj;

    unsafe extern "win64" fn plain_qi(
        this: *mut ComObj<PlainObj>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        com::qi_helper(this, iid, out, &[])
    }

    fn plain_vtable() -> *const usize {
        static VT: OnceLock<[usize; 3]> = OnceLock::new();
        com::register_vtable_once(&VT, || {
            [
                plain_qi as *const () as usize,
                com::com_add_ref::<PlainObj> as *const () as usize,
                com::com_release::<PlainObj> as *const () as usize,
            ]
        })
    }

    #[test]
    fn shcore_helper_ordinals_stay_anonymous() {
        let slots: &[(u16, &str, *const ())] = &[
            (106, "StreamCopyTo", StreamCopyTo as *const ()),
            (109, "SHCreateStreamOnModuleResourceW", SHCreateStreamOnModuleResourceW as *const ()),
            (110, "SHCreateStreamOnDllResourceW", SHCreateStreamOnDllResourceW as *const ()),
            (120, "SHRegGetCLSIDKey", crate::misc::shlwapi::SHRegGetCLSIDKeyW as *const ()),
            (141, "IUnknown_RemoveBackReferences", IUnknown_RemoveBackReferences as *const ()),
            (152, "SHUnicodeToAnsiCPAlloc", SHUnicodeToAnsiCPAlloc as *const ()),
            (153, "SHAnsiToUnicodeCPAlloc", SHAnsiToUnicodeCPAlloc as *const ()),
            (185, "SHGetSizeShared", crate::misc::shlwapi::SHGetSizeShared as *const ()),
        ];
        for &(ord, name, ptr) in slots {
            assert_eq!(crate::lookup_ordinal("shcore.dll", ord), Some(ptr), "ordinal #{ord}");
            assert!(crate::lookup("shcore.dll", name).is_none(), "unexpected named export {name}");
            assert!(crate::lookup("shcore.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn module_and_dll_resource_streams_copy_payload_and_validate_inputs() {
        unsafe {
            let payload = b"SHCORE-RSRC-PAYLOAD-109";
            let mut pe = synthetic_pe_with_rcdata(42, payload);
            let hmod = pe.0.as_mut_ptr() as HMODULE;
            let mut raw = [0xeeu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<LPVOID>();

            assert_eq!(
                SHCreateStreamOnModuleResourceW(hmod, 42usize as LPCWSTR, 10usize as LPCWSTR, out),
                S_OK
            );
            assert_eq!((raw[0], raw[9]), (0xee, 0xee));
            let stream = ComPtr::from_raw(out.read_unaligned()).unwrap();

            // Zeroing source PE proves the stream owns an independent copy.
            pe.0.fill(0);
            let mut size = 0u64;
            assert_eq!(IStream_Size(stream.as_ptr(), &mut size), S_OK);
            assert_eq!(size, payload.len() as u64);
            let mut got = vec![0u8; payload.len()];
            assert_eq!(
                IStream_Read(stream.as_ptr(), got.as_mut_ptr().cast(), payload.len() as u32),
                S_OK
            );
            assert_eq!(got.as_slice(), payload);
            drop(stream);

            // Error paths
            let mut out_ptr = 1usize as LPVOID;
            assert_eq!(
                SHCreateStreamOnModuleResourceW(hmod, 42usize as LPCWSTR, 10usize as LPCWSTR, null_mut()),
                E_POINTER
            );
            assert_eq!(
                SHCreateStreamOnModuleResourceW(hmod, null(), 10usize as LPCWSTR, &mut out_ptr),
                E_INVALIDARG
            );
            assert!(out_ptr.is_null());

            let pe2 = synthetic_pe_with_rcdata(42, b"abc");
            assert!(
                SHCreateStreamOnModuleResourceW(
                    pe2.0.as_ptr() as HMODULE,
                    99usize as LPCWSTR,
                    10usize as LPCWSTR,
                    &mut out_ptr
                ) < 0
            );
            assert!(out_ptr.is_null());

            // DllResourceW validation and missing-loader error path
            assert_eq!(
                SHCreateStreamOnDllResourceW(null(), 42usize as LPCWSTR, 10usize as LPCWSTR, &mut out_ptr),
                E_INVALIDARG
            );
            assert_eq!(
                SHCreateStreamOnDllResourceW(1usize as LPCWSTR, 42usize as LPCWSTR, 10usize as LPCWSTR, &mut out_ptr),
                E_POINTER
            );
            let missing = crate::strings::to_wide_z("nonexistent_shcore_res.dll");
            assert_eq!(
                SHCreateStreamOnDllResourceW(missing.as_ptr(), 42usize as LPCWSTR, 10usize as LPCWSTR, &mut out_ptr),
                win32_error(err::ERROR_MOD_NOT_FOUND)
            );
            assert!(out_ptr.is_null());
        }
    }

    #[test]
    fn remove_back_references_invokes_interface_and_handles_absent_or_null() {
        unsafe {
            assert_eq!(IUnknown_RemoveBackReferences(null_mut()), S_OK);
            assert_eq!(IUnknown_RemoveBackReferences(1usize as LPVOID), E_POINTER);

            let plain = ComObj::new(plain_vtable(), PlainObj);
            assert_eq!(IUnknown_RemoveBackReferences(plain.cast()), S_OK);
            assert_eq!(ComObj::release(plain), 0);

            let ok_obj = ComObj::new(
                back_ref_vtable(),
                BackRefTarget {
                    calls: AtomicU32::new(0),
                    hr: S_OK,
                },
            );
            assert_eq!(IUnknown_RemoveBackReferences(ok_obj.cast()), S_OK);
            assert_eq!(ComObj::inner(ok_obj).calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::release(ok_obj), 0);

            let err_obj = ComObj::new(
                back_ref_vtable(),
                BackRefTarget {
                    calls: AtomicU32::new(0),
                    hr: E_FAIL,
                },
            );
            assert_eq!(IUnknown_RemoveBackReferences(err_obj.cast()), E_FAIL);
            assert_eq!(ComObj::inner(err_obj).calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::release(err_obj), 0);
        }
    }

    #[test]
    fn cp_alloc_roundtrips_utf8_cp1252_and_validates_errors() {
        unsafe {
            // Wide -> CP1252 (Euro sign U+20AC -> 0x80) with unaligned out pointer
            let wide_euro: [u16; 3] = [b'A' as u16, 0x20ac, 0];
            let mut raw = [0x77u8; 10];
            let out_a = raw.as_mut_ptr().add(1).cast::<LPSTR>();
            assert_eq!(SHUnicodeToAnsiCPAlloc(1252, wide_euro.as_ptr(), out_a), S_OK);
            assert_eq!((raw[0], raw[9]), (0x77, 0x77));
            let ansi_ptr = out_a.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(ansi_ptr, 3), b"A\x80\0");

            // CP1252 -> Wide roundtrip
            let mut raw_w = [0x88u8; 10];
            let out_w = raw_w.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(SHAnsiToUnicodeCPAlloc(1252, ansi_ptr, out_w), S_OK);
            assert_eq!((raw_w[0], raw_w[9]), (0x88, 0x88));
            let wide_ptr = out_w.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(wide_ptr, 3), &wide_euro);
            CoTaskMemFree(ansi_ptr.cast());
            CoTaskMemFree(wide_ptr.cast());

            // CP_WINUNICODE (1200) maps to UTF-8, including surrogate pairs
            let wide_emoji: [u16; 4] = [b'X' as u16, 0xd83d, 0xde80, 0];
            let mut utf8_ptr = null_mut();
            assert_eq!(SHUnicodeToAnsiCPAlloc(CP_WINUNICODE, wide_emoji.as_ptr(), &mut utf8_ptr), S_OK);
            assert_eq!(std::slice::from_raw_parts(utf8_ptr, 6), b"X\xf0\x9f\x9a\x80\0");
            let mut back_w = null_mut();
            assert_eq!(SHAnsiToUnicodeCPAlloc(nls::CP_UTF8, utf8_ptr, &mut back_w), S_OK);
            assert_eq!(std::slice::from_raw_parts(back_w, 4), &wide_emoji);
            CoTaskMemFree(utf8_ptr.cast());
            CoTaskMemFree(back_w.cast());

            // Empty strings allocate valid 1-unit NUL buffers
            let empty_w = [0u16];
            assert_eq!(SHUnicodeToAnsiCPAlloc(nls::CP_UTF8, empty_w.as_ptr(), &mut utf8_ptr), S_OK);
            assert!(!utf8_ptr.is_null() && utf8_ptr.read_unaligned() == 0);
            CoTaskMemFree(utf8_ptr.cast());

            let empty_a = [0u8];
            assert_eq!(SHAnsiToUnicodeCPAlloc(nls::CP_UTF8, empty_a.as_ptr(), &mut back_w), S_OK);
            assert!(!back_w.is_null() && back_w.read_unaligned() == 0);
            CoTaskMemFree(back_w.cast());

            // Error cases
            let mut bad_a = 1usize as LPSTR;
            assert_eq!(SHUnicodeToAnsiCPAlloc(nls::CP_UTF8, wide_euro.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(SHUnicodeToAnsiCPAlloc(nls::CP_UTF8, null(), &mut bad_a), E_INVALIDARG);
            assert!(bad_a.is_null());
            assert_eq!(SHUnicodeToAnsiCPAlloc(nls::CP_UTF8, 1usize as LPCWSTR, &mut bad_a), E_POINTER);
            assert!(SHUnicodeToAnsiCPAlloc(999_999, wide_euro.as_ptr(), &mut bad_a) < 0);
            assert!(bad_a.is_null());

            let mut bad_w = 1usize as LPWSTR;
            assert_eq!(SHAnsiToUnicodeCPAlloc(nls::CP_UTF8, empty_a.as_ptr(), null_mut()), E_POINTER);
            assert_eq!(SHAnsiToUnicodeCPAlloc(nls::CP_UTF8, null(), &mut bad_w), E_INVALIDARG);
            assert!(bad_w.is_null());
            assert_eq!(SHAnsiToUnicodeCPAlloc(nls::CP_UTF8, 1usize as LPCSTR, &mut bad_w), E_POINTER);
            assert!(SHAnsiToUnicodeCPAlloc(999_999, empty_a.as_ptr(), &mut bad_w) < 0);
            assert!(bad_w.is_null());
        }
    }

    #[test]
    fn stream_copy_to_copies_multi_chunk_partial_and_eof_with_unaligned_counts() {
        use crate::misc::shcore::{IStream_Reset, IStream_Write};
        use std::sync::Mutex;

        struct ChunkedStream {
            data: Mutex<Vec<u8>>,
            pos: Mutex<usize>,
            max_read: usize,
            max_write: usize,
            fail_read_after: Option<(usize, HRESULT)>,
            fail_write_after: Option<(usize, HRESULT)>,
            stall_write: bool,
        }

        unsafe extern "win64" fn chunked_qi(
            this: *mut ComObj<ChunkedStream>,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> HRESULT {
            com::qi_helper(this, iid, out, &[com::IID_ISequentialStream, com::IID_IStream])
        }

        unsafe extern "win64" fn chunked_read(
            this: *mut ComObj<ChunkedStream>,
            dst: *mut c_void,
            count: u32,
            done: *mut u32,
        ) -> HRESULT {
            let s = ComObj::inner(this);
            let data = s.data.lock().unwrap();
            let mut pos = s.pos.lock().unwrap();
            if let Some((limit, hr)) = s.fail_read_after {
                if *pos >= limit {
                    if !done.is_null() {
                        done.write_unaligned(0);
                    }
                    return hr;
                }
            }
            let avail = data.len().saturating_sub(*pos);
            let take = avail.min(count as usize).min(s.max_read);
            if take != 0 {
                copy_nonoverlapping(data.as_ptr().add(*pos), dst.cast(), take);
                *pos += take;
            }
            if !done.is_null() {
                done.write_unaligned(take as u32);
            }
            if take == 0 && count != 0 {
                S_FALSE
            } else {
                S_OK
            }
        }

        unsafe extern "win64" fn chunked_write(
            this: *mut ComObj<ChunkedStream>,
            src: *const c_void,
            count: u32,
            done: *mut u32,
        ) -> HRESULT {
            let s = ComObj::inner(this);
            if s.stall_write {
                if !done.is_null() {
                    done.write_unaligned(0);
                }
                return S_OK;
            }
            let mut data = s.data.lock().unwrap();
            if let Some((limit, hr)) = s.fail_write_after {
                let rem = limit.saturating_sub(data.len());
                let take = rem.min(count as usize);
                if take != 0 {
                    data.extend_from_slice(std::slice::from_raw_parts(src.cast::<u8>(), take));
                }
                if !done.is_null() {
                    done.write_unaligned(take as u32);
                }
                if take < count as usize || data.len() >= limit {
                    return hr;
                }
                return S_OK;
            }
            let take = (count as usize).min(s.max_write);
            if take != 0 {
                data.extend_from_slice(std::slice::from_raw_parts(src.cast::<u8>(), take));
            }
            if !done.is_null() {
                done.write_unaligned(take as u32);
            }
            S_OK
        }

        // Leave slot 7 (IStream::CopyTo) null to prove StreamCopyTo uses Read/Write only.
        fn chunked_vtable() -> *const usize {
            static VT: OnceLock<[usize; 8]> = OnceLock::new();
            com::register_vtable_once(&VT, || {
                [
                    chunked_qi as *const () as usize,
                    com::com_add_ref::<ChunkedStream> as *const () as usize,
                    com::com_release::<ChunkedStream> as *const () as usize,
                    chunked_read as *const () as usize,
                    chunked_write as *const () as usize,
                    0,
                    0,
                    0,
                ]
            })
        }

        unsafe {
            let payload: Vec<u8> = (0..9001).map(|i| ((i * 37 + 11) % 251) as u8).collect();
            let src = ComPtr::from_raw(SHCreateMemStream(payload.as_ptr(), payload.len() as u32))
                .unwrap();
            let dst = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();

            // Advance both cursors before copying.
            let mut first = 0u8;
            assert_eq!(IStream_Read(src.as_ptr(), (&raw mut first).cast(), 1), S_OK);
            assert_eq!(first, payload[0]);
            assert_eq!(IStream_Write(dst.as_ptr(), b"Z".as_ptr().cast(), 1), S_OK);

            // Zero-byte copy does not advance either stream.
            let mut read_raw = [0xaau8; 10];
            let mut write_raw = [0xbbu8; 10];
            let pcb_read = read_raw.as_mut_ptr().add(1).cast::<u64>();
            let pcb_written = write_raw.as_mut_ptr().add(1).cast::<u64>();
            pcb_read.write_unaligned(0x1122_3344_5566_7788);
            pcb_written.write_unaligned(0x8877_6655_4433_2211);
            assert_eq!(StreamCopyTo(src.as_ptr(), dst.as_ptr(), 0, pcb_read, pcb_written), S_OK);
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (0, 0));
            assert_eq!((read_raw[0], read_raw[9], write_raw[0], write_raw[9]), (0xaa, 0xaa, 0xbb, 0xbb));

            // Multi-chunk exact copy (5000 bytes > 4096 stack buffer).
            assert_eq!(
                StreamCopyTo(src.as_ptr(), dst.as_ptr(), 5000, pcb_read, pcb_written),
                S_OK
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (5000, 5000));
            assert_eq!((read_raw[0], read_raw[9], write_raw[0], write_raw[9]), (0xaa, 0xaa, 0xbb, 0xbb));

            // Copy remaining 4000 bytes to EOF with u64::MAX.
            assert_eq!(
                StreamCopyTo(src.as_ptr(), dst.as_ptr(), u64::MAX, pcb_read, pcb_written),
                S_OK
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (4000, 4000));

            // Already at EOF -> S_OK with 0/0.
            assert_eq!(
                StreamCopyTo(src.as_ptr(), dst.as_ptr(), 64, pcb_read, pcb_written),
                S_OK
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (0, 0));

            let mut total_size = 0u64;
            assert_eq!(IStream_Size(dst.as_ptr(), &mut total_size), S_OK);
            assert_eq!(total_size, payload.len() as u64);
            assert_eq!(IStream_Reset(dst.as_ptr()), S_OK);
            let mut copied = vec![0u8; payload.len()];
            assert_eq!(
                IStream_Read(dst.as_ptr(), copied.as_mut_ptr().cast(), copied.len() as u32),
                S_OK
            );
            assert_eq!(copied[0], b'Z');
            assert_eq!(&copied[1..], &payload[1..]);

            // Optional null output pointers (both null, read-only, write-only).
            assert_eq!(IStream_Reset(src.as_ptr()), S_OK);
            let dst2 = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            assert_eq!(StreamCopyTo(src.as_ptr(), dst2.as_ptr(), 10, null_mut(), null_mut()), S_OK);
            assert_eq!(StreamCopyTo(src.as_ptr(), dst2.as_ptr(), 15, pcb_read, null_mut()), S_OK);
            assert_eq!(pcb_read.read_unaligned(), 15);
            assert_eq!(StreamCopyTo(src.as_ptr(), dst2.as_ptr(), 20, null_mut(), pcb_written), S_OK);
            assert_eq!(pcb_written.read_unaligned(), 20);
            assert_eq!(IStream_Size(dst2.as_ptr(), &mut total_size), S_OK);
            assert_eq!(total_size, 45);

            // Partial reads (5 bytes/call) + partial writes (3 bytes/call) + null slot 7.
            let csrc = ComObj::new(
                chunked_vtable(),
                ChunkedStream {
                    data: Mutex::new(b"0123456789abcdefXYZ".to_vec()),
                    pos: Mutex::new(0),
                    max_read: 5,
                    max_write: 16,
                    fail_read_after: None,
                    fail_write_after: None,
                    stall_write: false,
                },
            );
            let cdst = ComObj::new(
                chunked_vtable(),
                ChunkedStream {
                    data: Mutex::new(Vec::new()),
                    pos: Mutex::new(0),
                    max_read: 16,
                    max_write: 3,
                    fail_read_after: None,
                    fail_write_after: None,
                    stall_write: false,
                },
            );
            assert_eq!(
                StreamCopyTo(csrc.cast(), cdst.cast(), u64::MAX, pcb_read, pcb_written),
                S_OK
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (19, 19));
            assert_eq!(ComObj::inner(cdst).data.lock().unwrap().as_slice(), b"0123456789abcdefXYZ");
            assert_eq!(ComObj::release(csrc), 0);
            assert_eq!(ComObj::release(cdst), 0);

            // Mid-read failure propagates exact HRESULT and preserves earlier counts.
            const STG_E_READFAULT: HRESULT = 0x8003_001eu32 as i32;
            let err_src = ComObj::new(
                chunked_vtable(),
                ChunkedStream {
                    data: Mutex::new(b"abcdefghij".to_vec()),
                    pos: Mutex::new(0),
                    max_read: 4,
                    max_write: 4,
                    fail_read_after: Some((4, STG_E_READFAULT)),
                    fail_write_after: None,
                    stall_write: false,
                },
            );
            let sink = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            assert_eq!(
                StreamCopyTo(err_src.cast(), sink.as_ptr(), 10, pcb_read, pcb_written),
                STG_E_READFAULT
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (4, 4));
            assert_eq!(ComObj::release(err_src), 0);

            // Mid-write failure after partial bytes propagates exact HRESULT and read/write counts.
            const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;
            let full_dst = ComObj::new(
                chunked_vtable(),
                ChunkedStream {
                    data: Mutex::new(Vec::new()),
                    pos: Mutex::new(0),
                    max_read: 16,
                    max_write: 16,
                    fail_read_after: None,
                    fail_write_after: Some((5, STG_E_MEDIUMFULL)),
                    stall_write: false,
                },
            );
            let small_src = ComPtr::from_raw(SHCreateMemStream(b"0123456789".as_ptr(), 10)).unwrap();
            assert_eq!(
                StreamCopyTo(small_src.as_ptr(), full_dst.cast(), 10, pcb_read, pcb_written),
                STG_E_MEDIUMFULL
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (10, 5));
            assert_eq!(ComObj::inner(full_dst).data.lock().unwrap().as_slice(), b"01234");
            assert_eq!(ComObj::release(full_dst), 0);

            // Stalled zero-progress Write fails cleanly instead of looping forever.
            let stall_dst = ComObj::new(
                chunked_vtable(),
                ChunkedStream {
                    data: Mutex::new(Vec::new()),
                    pos: Mutex::new(0),
                    max_read: 16,
                    max_write: 16,
                    fail_read_after: None,
                    fail_write_after: None,
                    stall_write: true,
                },
            );
            assert_eq!(IStream_Reset(small_src.as_ptr()), S_OK);
            assert_eq!(
                StreamCopyTo(small_src.as_ptr(), stall_dst.cast(), 4, pcb_read, pcb_written),
                STG_E_WRITEFAULT
            );
            assert_eq!((pcb_read.read_unaligned(), pcb_written.read_unaligned()), (4, 0));
            assert_eq!(ComObj::release(stall_dst), 0);
        }
    }

    #[test]
    fn stream_copy_to_rejects_null_inaccessible_and_unimplemented_slots() {
        unsafe {
            let mem = ComPtr::from_raw(SHCreateMemStream(b"abc".as_ptr(), 3)).unwrap();
            let mut r = 99u64;
            let mut w = 88u64;

            assert_eq!(StreamCopyTo(null_mut(), mem.as_ptr(), 3, &mut r, &mut w), E_POINTER);
            assert_eq!((r, w), (0, 0));

            r = 77;
            w = 66;
            assert_eq!(StreamCopyTo(mem.as_ptr(), null_mut(), 0, &mut r, &mut w), E_POINTER);
            assert_eq!((r, w), (0, 0));

            assert_eq!(
                StreamCopyTo(1usize as LPVOID, mem.as_ptr(), 3, &mut r, &mut w),
                E_POINTER
            );
            assert_eq!(
                StreamCopyTo(mem.as_ptr(), 1usize as LPVOID, 3, &mut r, &mut w),
                E_POINTER
            );

            // Invalid pcb_written leaves valid pcb_read untouched.
            r = 55;
            assert_eq!(
                StreamCopyTo(mem.as_ptr(), mem.as_ptr(), 1, &mut r, 1usize as *mut u64),
                E_POINTER
            );
            assert_eq!(r, 55);
            assert_eq!(
                StreamCopyTo(mem.as_ptr(), mem.as_ptr(), 1, 1usize as *mut u64, &mut w),
                E_POINTER
            );

            // Null Read / Write vtable slots return E_NOTIMPL.
            let empty_vt = com::register_vtable([0usize; 5]);
            let mut fake_obj = empty_vt.as_ptr();
            let fake: LPVOID = (&raw mut fake_obj).cast();
            r = 12;
            w = 34;
            assert_eq!(StreamCopyTo(fake, mem.as_ptr(), 3, &mut r, &mut w), E_NOTIMPL);
            assert_eq!((r, w), (0, 0));
            r = 12;
            w = 34;
            assert_eq!(StreamCopyTo(mem.as_ptr(), fake, 3, &mut r, &mut w), E_NOTIMPL);
            assert_eq!((r, w), (0, 0));
        }
    }
}
