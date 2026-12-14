//! Guest-local `ReadOleStg` and `WriteOleStg` (`\x01Ole` stream helpers).
//!
//! Verified Win64 signatures and binary format:
//! - `ReadOleStg(LPSTORAGE pstg, DWORD *pdwFlags, DWORD *pdwOptUpdate, DWORD *pdwReserved, LPMONIKER *ppmk, LPSTREAM *ppstmOut) -> HRESULT`
//!   (`mingw-w64 lib32/ole32.def` `ReadOleStg@24`).
//! - `WriteOleStg(LPSTORAGE pstg, IOleObject *pOleObj, DWORD dwReserved, LPSTREAM *ppstmOut) -> HRESULT`
//!   (`mingw-w64 lib32/ole32.def` `WriteOleStg@16`).
//! - `[MS-OLEDS]` Section 2.3.3 (`OleStream` `\x01Ole` layout):
//!   `Version (0x02000001)` | `Flags` | `LinkUpdateOption` | `Reserved1` |
//!   `ReservedMonikerStreamSize` (0 or `4 + len(CLSID || IPersistStream data)`).

use super::{
    read_exact, storage_stream, write_exact, OLE, OLE_CONVERT, OLE_DOCUMENT, OLE_VERSION,
    STGM_CREATE, STGM_READWRITE, STG_E_INVALIDHEADER,
};
use crate::com::{com_call_qi, com_call_slot_raw, guid, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use crate::misc::{combase, coml2};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};

const OBJFLAGS_LINK: u32 = 1;
const OBJFLAGS_PRESERVE_MASK: u32 = OLE_CONVERT | OLE_DOCUMENT;
const OLEGETMONIKER_ONLYIFTHERE: u32 = 1;
const OLEWHICHMK_OBJREL: u32 = 2;
const MAX_MONIKER_STREAM: usize = 1 << 20;

const IID_IOLELINK: Guid = guid("0000011d-0000-0000-c000-000000000046");
const IID_IMONIKER: Guid = guid("0000000f-0000-0000-c000-000000000046");

fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), true).is_none()
}

unsafe fn seek_stream(stream: &ComPtr, origin: u32) -> Result<u64, HRESULT> {
    combase::interface::method(stream.as_ptr(), 5)?;
    let mut pos = 0u64;
    let hr = com_call_slot_raw(
        stream.as_ptr(),
        5,
        &[0, origin as u64, addr_of_mut!(pos) as u64],
    )
    .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(pos)
}

unsafe fn create_memory_stream() -> Result<ComPtr, HRESULT> {
    let mut raw = null_mut();
    let hr = super::super::CreateStreamOnHGlobal(null_mut(), TRUE, &mut raw);
    if hr < 0 {
        return Err(hr);
    }
    combase::interface::method(raw, 2)?;
    ComPtr::from_raw(raw).ok_or(E_FAIL)
}

unsafe fn save_moniker_bytes(mk: &ComPtr) -> Result<Vec<u8>, HRESULT> {
    combase::interface::method(mk.as_ptr(), 3)?;
    combase::interface::method(mk.as_ptr(), 6)?;
    let mut class = Guid::ZERO;
    let hr = com_call_slot_raw(mk.as_ptr(), 3, &[addr_of_mut!(class) as u64])
        .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    if !super::super::moniker::known_class(class) {
        return Err(STG_E_INVALIDHEADER);
    }
    let stream = create_memory_stream()?;
    let hr = coml2::WriteClassStm(stream.as_ptr(), &class);
    if hr < 0 {
        return Err(hr);
    }
    let hr = com_call_slot_raw(mk.as_ptr(), 6, &[stream.as_usize() as u64, 0])
        .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let len = u32::try_from(seek_stream(&stream, 2)?).map_err(|_| E_OUTOFMEMORY)? as usize;
    if len < 16 || len > MAX_MONIKER_STREAM {
        return Err(STG_E_INVALIDHEADER);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    data.resize(len, 0);
    seek_stream(&stream, 0)?;
    read_exact(&stream, &mut data)?;
    Ok(data)
}

unsafe fn load_moniker_bytes(bytes: &[u8]) -> Result<ComPtr, HRESULT> {
    if bytes.len() < 16 {
        return Err(STG_E_INVALIDHEADER);
    }
    let class = Guid::from_bytes(bytes[..16].try_into().unwrap());
    let mut raw = null_mut();
    let Some(hr) = super::super::moniker::create_instance(class, IID_IMONIKER, null_mut(), &mut raw)
    else {
        return Err(STG_E_INVALIDHEADER);
    };
    if hr < 0 {
        return Err(hr);
    }
    combase::interface::method(raw, 2)?;
    let mk = ComPtr::from_raw(raw).ok_or(E_FAIL)?;
    combase::interface::method(mk.as_ptr(), 5)?;
    let stream = create_memory_stream()?;
    write_exact(&stream, &bytes[16..])?;
    seek_stream(&stream, 0)?;
    let hr = com_call_slot_raw(mk.as_ptr(), 5, &[stream.as_usize() as u64])
        .ok_or(E_NOTIMPL)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    Ok(mk)
}

unsafe fn read_existing_preserved_flags(storage: *mut c_void) -> u32 {
    let Ok(stream) = storage_stream(storage, OLE, 0, false) else {
        return 0;
    };
    let mut header = [0u8; 8];
    if read_exact(&stream, &mut header).is_err() {
        return 0;
    }
    let version = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if version != OLE_VERSION {
        return 0;
    }
    u32::from_le_bytes([header[4], header[5], header[6], header[7]]) & OBJFLAGS_PRESERVE_MASK
}

unsafe fn inspect_ole_object(object: *mut c_void) -> Result<(u32, u32, Option<ComPtr>), HRESULT> {
    for slot in 0..3 {
        combase::interface::method(object, slot)?;
    }
    let mut link_raw = null_mut();
    let qi_hr = com_call_qi(object, &IID_IOLELINK, &mut link_raw);
    if qi_hr == S_OK && !link_raw.is_null() {
        combase::interface::method(link_raw, 2)?;
        let link = ComPtr::from_raw(link_raw).ok_or(E_FAIL)?;
        let mut opt_update = 0u32;
        if combase::interface::method(link.as_ptr(), 4).is_ok() {
            let hr = com_call_slot_raw(link.as_ptr(), 4, &[addr_of_mut!(opt_update) as u64])
                .unwrap_or(E_FAIL as u64) as HRESULT;
            if hr < 0 {
                opt_update = 0;
            }
        }
        let mut mk_raw = null_mut::<c_void>();
        let mk = if combase::interface::method(link.as_ptr(), 6).is_ok() {
            let hr = com_call_slot_raw(link.as_ptr(), 6, &[addr_of_mut!(mk_raw) as u64])
                .unwrap_or(E_FAIL as u64) as HRESULT;
            if hr == S_OK && !mk_raw.is_null() && combase::interface::method(mk_raw, 2).is_ok() {
                ComPtr::from_raw(mk_raw)
            } else {
                None
            }
        } else {
            None
        };
        return Ok((OBJFLAGS_LINK, opt_update, mk));
    }

    // Embedded IOleObject: optionally query relative moniker via slot 8 (GetMoniker).
    let mut mk_raw = null_mut::<c_void>();
    let mk = if combase::interface::method(object, 8).is_ok() {
        let hr = com_call_slot_raw(
            object,
            8,
            &[
                OLEGETMONIKER_ONLYIFTHERE as u64,
                OLEWHICHMK_OBJREL as u64,
                addr_of_mut!(mk_raw) as u64,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT;
        if hr == S_OK && !mk_raw.is_null() && combase::interface::method(mk_raw, 2).is_ok() {
            ComPtr::from_raw(mk_raw)
        } else {
            None
        }
    } else {
        None
    };
    Ok((0, 0, mk))
}

pub unsafe extern "win64" fn WriteOleStg(
    pstg: *mut c_void,
    p_ole_obj: *mut c_void,
    dw_reserved: u32,
    ppstm_out: *mut *mut c_void,
) -> HRESULT {
    if !ppstm_out.is_null() {
        if !writable(ppstm_out) {
            return E_POINTER;
        }
        ppstm_out.write_unaligned(null_mut());
    }
    if pstg.is_null() {
        return E_INVALIDARG;
    }

    let preserved = read_existing_preserved_flags(pstg);
    let (obj_flags, opt_update, mk) = if p_ole_obj.is_null() {
        (0u32, 0u32, None)
    } else {
        match inspect_ole_object(p_ole_obj) {
            Ok(info) => info,
            Err(hr) => return hr,
        }
    };
    let flags = preserved | obj_flags;

    let mk_bytes = if let Some(ref moniker) = mk {
        match save_moniker_bytes(moniker) {
            Ok(bytes) => bytes,
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let mk_field = if mk_bytes.is_empty() {
        0u32
    } else {
        match u32::try_from(mk_bytes.len().saturating_add(4)) {
            Ok(n) => n,
            Err(_) => return E_OUTOFMEMORY,
        }
    };

    let stream = match storage_stream(pstg, OLE, STGM_READWRITE | STGM_CREATE, true) {
        Ok(stream) => stream,
        Err(hr) => return hr,
    };

    let mut payload = Vec::new();
    if payload.try_reserve_exact(20 + mk_bytes.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    payload.extend_from_slice(&OLE_VERSION.to_le_bytes());
    payload.extend_from_slice(&flags.to_le_bytes());
    payload.extend_from_slice(&opt_update.to_le_bytes());
    payload.extend_from_slice(&dw_reserved.to_le_bytes());
    payload.extend_from_slice(&mk_field.to_le_bytes());
    payload.extend_from_slice(&mk_bytes);

    if let Err(hr) = write_exact(&stream, &payload) {
        return hr;
    }

    if !ppstm_out.is_null() {
        ppstm_out.write_unaligned(stream.into_raw());
    }
    S_OK
}

pub unsafe extern "win64" fn ReadOleStg(
    pstg: *mut c_void,
    pdw_flags: *mut u32,
    pdw_opt_update: *mut u32,
    pdw_reserved: *mut u32,
    ppmk: *mut *mut c_void,
    ppstm_out: *mut *mut c_void,
) -> HRESULT {
    if (!pdw_flags.is_null() && !writable(pdw_flags))
        || (!pdw_opt_update.is_null() && !writable(pdw_opt_update))
        || (!pdw_reserved.is_null() && !writable(pdw_reserved))
        || (!ppmk.is_null() && !writable(ppmk))
        || (!ppstm_out.is_null() && !writable(ppstm_out))
    {
        return E_POINTER;
    }
    if !pdw_flags.is_null() {
        pdw_flags.write_unaligned(0);
    }
    if !pdw_opt_update.is_null() {
        pdw_opt_update.write_unaligned(0);
    }
    if !pdw_reserved.is_null() {
        pdw_reserved.write_unaligned(0);
    }
    if !ppmk.is_null() {
        ppmk.write_unaligned(null_mut());
    }
    if !ppstm_out.is_null() {
        ppstm_out.write_unaligned(null_mut());
    }
    if pstg.is_null() {
        return E_INVALIDARG;
    }

    let stream = match storage_stream(pstg, OLE, 0, false) {
        Ok(stream) => stream,
        Err(hr) => return hr,
    };

    let mut header = [0u8; 20];
    if let Err(hr) = read_exact(&stream, &mut header) {
        return hr;
    }
    let version = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if version != OLE_VERSION {
        return STG_E_INVALIDHEADER;
    }
    let flags = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let opt_update = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    let reserved = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    let mk_size = u32::from_le_bytes([header[16], header[17], header[18], header[19]]) as usize;

    let loaded_mk = match mk_size {
        0 => None,
        1..20 => return STG_E_INVALIDHEADER,
        n if n > MAX_MONIKER_STREAM => return STG_E_INVALIDHEADER,
        n => {
            let mut mk_bytes = Vec::new();
            if mk_bytes.try_reserve_exact(n - 4).is_err() {
                return E_OUTOFMEMORY;
            }
            mk_bytes.resize(n - 4, 0);
            if let Err(hr) = read_exact(&stream, &mut mk_bytes) {
                return hr;
            }
            if !ppmk.is_null() {
                match load_moniker_bytes(&mk_bytes) {
                    Ok(mk) => Some(mk),
                    Err(hr) => return hr,
                }
            } else {
                None
            }
        }
    };

    if !pdw_flags.is_null() {
        pdw_flags.write_unaligned(flags);
    }
    if !pdw_opt_update.is_null() {
        pdw_opt_update.write_unaligned(opt_update);
    }
    if !pdw_reserved.is_null() {
        pdw_reserved.write_unaligned(reserved);
    }
    if let Some(mk) = loaded_mk {
        ppmk.write_unaligned(mk.into_raw());
    }
    if !ppstm_out.is_null() {
        ppstm_out.write_unaligned(stream.into_raw());
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::STG_E_FILENOTFOUND;
    use super::*;
    use crate::com::{com_call_release, register_vtable_once, IID_IUnknown};
    use crate::misc::ole32::{
        com_stream_read, com_stream_write, CreateFileMoniker, GetDocumentBitStg, SetConvertStg,
        SetDocumentBitStg,
    };
    use crate::strings::to_wide_z;
    use std::ptr::null;
    use std::sync::OnceLock;

    const STGM_DELETEONRELEASE: u32 = 0x0400_0000;
    const OLEUPDATE_ONCALL: u32 = 3;

    #[repr(C)]
    struct MockLinkObj {
        vtable: *const usize,
        refs: u32,
        update_opt: u32,
        moniker: *mut c_void,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut MockLinkObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let id = iid.read_unaligned();
        if id == IID_IUnknown || id == IID_IOLELINK {
            (*this).refs += 1;
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut MockLinkObj) -> u32 {
        (*this).refs += 1;
        (*this).refs
    }

    unsafe extern "win64" fn mock_release(this: *mut MockLinkObj) -> u32 {
        (*this).refs -= 1;
        (*this).refs
    }

    unsafe extern "win64" fn mock_set_opt(_this: *mut MockLinkObj, _opt: u32) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_get_opt(this: *mut MockLinkObj, out: *mut u32) -> HRESULT {
        out.write_unaligned((*this).update_opt);
        S_OK
    }

    unsafe extern "win64" fn mock_set_mk(
        _this: *mut MockLinkObj,
        _mk: *mut c_void,
        _clsid: *const Guid,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_get_mk(
        this: *mut MockLinkObj,
        out: *mut *mut c_void,
    ) -> HRESULT {
        let mk = (*this).moniker;
        if mk.is_null() {
            out.write_unaligned(null_mut());
            return E_FAIL;
        }
        crate::com::com_call_add_ref(mk);
        out.write_unaligned(mk);
        S_OK
    }

    unsafe fn new_temp_storage() -> ComPtr {
        let mut raw = null_mut();
        let hr = coml2::StgCreateDocfile(
            null(),
            STGM_CREATE | STGM_READWRITE | 0x10 | STGM_DELETEONRELEASE,
            0,
            &mut raw,
        );
        assert_eq!(hr, S_OK);
        ComPtr::from_raw(raw).unwrap()
    }

    #[test]
    fn write_and_read_ole_stg_roundtrip_flags_moniker_and_tail_stream() {
        unsafe {
            let stg = new_temp_storage();

            // Negative checks
            assert_eq!(WriteOleStg(null_mut(), null_mut(), 0, null_mut()), E_INVALIDARG);
            assert_eq!(
                ReadOleStg(null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                ReadOleStg(stg.as_ptr(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut()),
                STG_E_FILENOTFOUND
            );
            assert_eq!(
                WriteOleStg(stg.as_ptr(), null_mut(), 0, 1usize as *mut *mut c_void),
                E_POINTER
            );
            assert_eq!(
                ReadOleStg(
                    stg.as_ptr(),
                    1usize as *mut u32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                E_POINTER
            );

            // Set convert + document bits first; WriteOleStg must preserve them.
            assert_eq!(SetConvertStg(stg.as_ptr(), TRUE), S_OK);
            assert_eq!(SetDocumentBitStg(stg.as_ptr(), TRUE), S_OK);

            // Build a linked mock object with a real FileMoniker.
            let mut mk_raw = null_mut();
            let path_w = to_wide_z("C:\\Temp\\ole_stg_target.bin");
            assert_eq!(CreateFileMoniker(path_w.as_ptr(), &mut mk_raw), S_OK);
            let mk = ComPtr::from_raw(mk_raw).unwrap();

            static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
            let mut obj = MockLinkObj {
                vtable: register_vtable_once(&VTBL, || {
                    [
                        mock_qi as *const () as usize,
                        mock_add_ref as *const () as usize,
                        mock_release as *const () as usize,
                        mock_set_opt as *const () as usize,
                        mock_get_opt as *const () as usize,
                        mock_set_mk as *const () as usize,
                        mock_get_mk as *const () as usize,
                    ]
                }),
                refs: 1,
                update_opt: OLEUPDATE_ONCALL,
                moniker: mk.as_ptr(),
            };

            let mut out_stm: *mut c_void = null_mut();
            assert_eq!(
                WriteOleStg(
                    stg.as_ptr(),
                    &mut obj as *mut MockLinkObj as *mut c_void,
                    0x1234_5678,
                    &mut out_stm,
                ),
                S_OK
            );
            assert!(!out_stm.is_null());
            assert_eq!(obj.refs, 1);

            // Caller appends trailing payload right after the \1Ole header+moniker.
            let tail = *b"TAIL";
            let mut written = 0u32;
            assert_eq!(com_stream_write(out_stm, tail.as_ptr().cast(), 4, &mut written), S_OK);
            assert_eq!(written, 4);
            com_call_release(out_stm);

            assert_eq!(GetDocumentBitStg(stg.as_ptr()), S_OK);

            // Read back with unaligned output slots.
            let mut flags_raw = [0x11u8; 6];
            let mut opt_raw = [0x22u8; 6];
            let mut res_raw = [0x33u8; 6];
            let mut mk_out_raw = [0x44u8; 10];
            let mut stm_out_raw = [0x55u8; 10];
            let p_flags = flags_raw.as_mut_ptr().add(1).cast::<u32>();
            let p_opt = opt_raw.as_mut_ptr().add(1).cast::<u32>();
            let p_res = res_raw.as_mut_ptr().add(1).cast::<u32>();
            let p_mk = mk_out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            let p_stm = stm_out_raw.as_mut_ptr().add(1).cast::<*mut c_void>();

            assert_eq!(
                ReadOleStg(stg.as_ptr(), p_flags, p_opt, p_res, p_mk, p_stm),
                S_OK
            );
            assert_eq!(
                p_flags.read_unaligned(),
                OBJFLAGS_LINK | OLE_CONVERT | OLE_DOCUMENT
            );
            assert_eq!(p_opt.read_unaligned(), OLEUPDATE_ONCALL);
            assert_eq!(p_res.read_unaligned(), 0x1234_5678);
            assert_eq!((flags_raw[0], flags_raw[5]), (0x11, 0x11));
            assert_eq!((opt_raw[0], opt_raw[5]), (0x22, 0x22));
            assert_eq!((res_raw[0], res_raw[5]), (0x33, 0x33));
            assert_eq!((mk_out_raw[0], mk_out_raw[9]), (0x44, 0x44));
            assert_eq!((stm_out_raw[0], stm_out_raw[9]), (0x55, 0x55));

            let loaded_mk = p_mk.read_unaligned();
            let loaded_stm = p_stm.read_unaligned();
            assert!(!loaded_mk.is_null());
            assert!(!loaded_stm.is_null());

            // Verify stream is positioned right at the appended tail bytes.
            let mut tail_read = [0u8; 4];
            let mut nread = 0u32;
            assert_eq!(
                com_stream_read(loaded_stm, tail_read.as_mut_ptr().cast(), 4, &mut nread),
                S_OK
            );
            assert_eq!((nread, tail_read), (4, *b"TAIL"));

            com_call_release(loaded_mk);
            com_call_release(loaded_stm);

            // Corrupted header version returns STG_E_INVALIDHEADER.
            let bad_stg = new_temp_storage();
            let bad_stm = storage_stream(bad_stg.as_ptr(), OLE, STGM_READWRITE | STGM_CREATE, true)
                .unwrap();
            write_exact(&bad_stm, &[0u8; 20]).unwrap();
            drop(bad_stm);
            assert_eq!(
                ReadOleStg(
                    bad_stg.as_ptr(),
                    p_flags,
                    p_opt,
                    p_res,
                    null_mut(),
                    null_mut()
                ),
                STG_E_INVALIDHEADER
            );
        }
    }
}
