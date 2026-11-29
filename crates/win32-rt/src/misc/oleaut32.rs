//! oleaut32.dll: BSTR allocation and VariantClear (imported by ordinal).

use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "VariantTimeToSystemTime",
    ptr: crate::Ptr(crate::bridge_entry!(variant_time_to_system_time_impl)),
}];
pub static ORDINALS: &[(u16, &str)] = &[
    (2, "SysAllocString"),
    (3, "SysReAllocString"),
    (4, "SysAllocStringLen"),
    (5, "SysReAllocStringLen"),
    (6, "SysFreeString"),
    (7, "SysStringLen"),
    (8, "VariantInit"),
    (9, "VariantClear"),
    (10, "VariantCopy"),
    (11, "VariantCopyInd"),
    (12, "VariantChangeType"),
    (15, "SafeArrayCreate"),
    (16, "SafeArrayDestroy"),
    (17, "SafeArrayGetDim"),
    (18, "SafeArrayGetElemsize"),
    (19, "SafeArrayGetUBound"),
    (20, "SafeArrayGetLBound"),
    (21, "SafeArrayLock"),
    (22, "SafeArrayUnlock"),
    (23, "SafeArrayAccessData"),
    (24, "SafeArrayUnaccessData"),
    (25, "SafeArrayGetElement"),
    (26, "SafeArrayPutElement"),
    (27, "SafeArrayCopy"),
    (36, "SafeArrayAllocDescriptor"),
    (37, "SafeArrayAllocData"),
    (38, "SafeArrayDestroyDescriptor"),
    (39, "SafeArrayDestroyData"),
    (40, "SafeArrayRedim"),
    (41, "SafeArrayAllocDescriptorEx"),
    (42, "SafeArrayCreateEx"),
    (43, "SafeArrayCreateVectorEx"),
    (44, "SafeArraySetRecordInfo"),
    (45, "SafeArrayGetRecordInfo"),
    (57, "SafeArraySetIID"),
    (67, "SafeArrayGetIID"),
    (77, "SafeArrayGetVartype"),
    (147, "VariantChangeTypeEx"),
    (148, "SafeArrayPtrOfIndex"),
    (149, "SysStringByteLen"),
    (150, "SysAllocStringByteLen"),
    (184, "SystemTimeToVariantTime"),
    (185, "VariantTimeToSystemTime"),
    (200, "GetErrorInfo"),
    (201, "SetErrorInfo"),
    (411, "SafeArrayCreateVector"),
    (412, "SafeArrayCopyData"),
    (413, "VectorFromBstr"),
    (414, "BstrFromVector"),
];

/// BSTR = u16 data preceded by a u32 byte length; NUL-terminated.
unsafe fn alloc_bstr(src: *const u8, bytes: usize) -> *mut u16 {
    let p = crate::heap::alloc(4 + bytes + 2, false) as *mut u8;
    if p.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(p as *mut u32, bytes as u32);
    if !src.is_null() {
        std::ptr::copy_nonoverlapping(src, p.add(4), bytes);
    } else {
        std::ptr::write_bytes(p.add(4), 0, bytes);
    }
    std::ptr::write_unaligned(p.add(4 + bytes) as *mut u16, 0);
    p.add(4) as *mut u16
}

pub unsafe extern "win64" fn SysAllocString(s: *const u16) -> *mut u16 {
    if s.is_null() {
        return std::ptr::null_mut();
    }
    alloc_bstr(s as *const u8, crate::strings::wcslen(s) * 2)
}
pub unsafe extern "win64" fn SysAllocStringLen(s: *const u16, n: u32) -> *mut u16 {
    alloc_bstr(s as *const u8, n as usize * 2)
}
pub unsafe extern "win64" fn SysAllocStringByteLen(s: *const u8, n: u32) -> *mut u16 {
    alloc_bstr(s, n as usize)
}
pub unsafe extern "win64" fn SysFreeString(b: *mut u16) {
    if !b.is_null() {
        crate::heap::free((b as *mut u8).sub(4) as *mut c_void);
    }
}
pub unsafe extern "win64" fn SysStringLen(b: *const u16) -> u32 {
    if b.is_null() {
        0
    } else {
        std::ptr::read_unaligned((b as *const u8).sub(4) as *const u32) / 2
    }
}
pub unsafe extern "win64" fn SysStringByteLen(b: *const u16) -> u32 {
    if b.is_null() {
        0
    } else {
        std::ptr::read_unaligned((b as *const u8).sub(4) as *const u32)
    }
}

struct ThreadErrorInfo(std::cell::Cell<*mut c_void>);

impl Drop for ThreadErrorInfo {
    fn drop(&mut self) {
        let p = self.0.replace(std::ptr::null_mut());
        if !p.is_null() {
            unsafe {
                crate::com::com_call_release(p);
            }
        }
    }
}

thread_local! {
    static THREAD_ERROR_INFO: ThreadErrorInfo = const { ThreadErrorInfo(std::cell::Cell::new(std::ptr::null_mut())) };
}

/// Clear and release any `IErrorInfo` stored on the current thread (used by `CoUninitialize`).
pub(crate) fn clear_thread_error_info() {
    let old = THREAD_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    if !old.is_null() {
        unsafe {
            crate::com::com_call_release(old);
        }
    }
}

/// `HRESULT SetErrorInfo(ULONG dwReserved, IErrorInfo *perrinfo)` (oleaut32 ordinal #201).
pub unsafe extern "win64" fn SetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> i32 {
    if dw_reserved != 0 {
        return crate::types::E_INVALIDARG;
    }
    let Ok(old) = THREAD_ERROR_INFO.try_with(|slot| {
        if !perrinfo.is_null() {
            crate::com::com_call_add_ref(perrinfo);
        }
        slot.0.replace(perrinfo)
    }) else {
        return crate::types::S_OK;
    };
    if !old.is_null() {
        crate::com::com_call_release(old);
    }
    crate::types::S_OK
}

/// `HRESULT GetErrorInfo(ULONG dwReserved, IErrorInfo **pperrinfo)` (oleaut32 ordinal #200).
/// Transfers ownership of the thread's current `IErrorInfo` pointer to the caller and clears
/// the thread slot, returning `S_OK` when present or `S_FALSE` when none is set.
pub unsafe extern "win64" fn GetErrorInfo(dw_reserved: u32, pperrinfo: *mut *mut c_void) -> i32 {
    if dw_reserved != 0 || pperrinfo.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let cur = THREAD_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    std::ptr::write_unaligned(pperrinfo, cur);
    if cur.is_null() {
        crate::types::S_FALSE
    } else {
        crate::types::S_OK
    }
}
const DISP_E_TYPEMISMATCH: i32 = 0x8002_0005u32 as i32;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;
const DISP_E_OVERFLOW: i32 = 0x8002_000Au32 as i32;
const DISP_E_BADINDEX: i32 = 0x8002_000Bu32 as i32;
const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000Du32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_VOID: u16 = 24;
const VT_SAFEARRAY: u16 = 27;
const VT_RECORD: u16 = 36;
const VT_INT_PTR: u16 = 37;
const VT_UINT_PTR: u16 = 38;
const VT_CLSID: u16 = 72;
const VT_TYPEMASK: u16 = 0x0FFF;
const VT_VECTOR: u16 = 0x1000;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;
const VT_RESERVED: u16 = 0x8000;

const VARIANT_ALPHABOOL: u16 = 0x0002;
const VARIANT_LOCALBOOL: u16 = 0x0010;

const FADF_AUTO: u16 = 0x0001;
const FADF_STATIC: u16 = 0x0002;
const FADF_EMBEDDED: u16 = 0x0004;
const FADF_FIXEDSIZE: u16 = 0x0010;
const FADF_RECORD: u16 = 0x0020;
const FADF_HAVEIID: u16 = 0x0040;
const FADF_HAVEVARTYPE: u16 = 0x0080;
const FADF_BSTR: u16 = 0x0100;
const FADF_UNKNOWN: u16 = 0x0200;
const FADF_DISPATCH: u16 = 0x0400;
const FADF_VARIANT: u16 = 0x0800;
const FADF_CREATEVECTOR: u16 = 0x2000;
const FADF_DATADELETED: u16 = 0x1000;

const IGNORED_COPY_FEATURES: u16 =
    FADF_AUTO | FADF_STATIC | FADF_EMBEDDED | FADF_FIXEDSIZE | FADF_CREATEVECTOR;

const SAFEARRAY_HIDDEN_SIZE: usize = 16;

const IRECORDINFO_RECORD_CLEAR: usize = 4;
const IRECORDINFO_RECORD_COPY: usize = 5;
const IRECORDINFO_GET_SIZE: usize = 8;
const IRECORDINFO_RECORD_CREATE: usize = 16;
const IRECORDINFO_RECORD_DESTROY: usize = 18;

/// Validate a `VARTYPE` according to Wine 11.23 `dlls/oleaut32/variant.c` (`VARIANT_ValidateType`,
/// LGPL-2.1-or-later).
fn variant_validate_type(vt: u16) -> i32 {
    let extra = vt & !VT_TYPEMASK;
    let base = vt & VT_TYPEMASK;
    if (extra & (VT_VECTOR | VT_RESERVED)) == 0
        && (base < VT_VOID || base == VT_RECORD || base == VT_CLSID)
    {
        if (extra & (VT_BYREF | VT_ARRAY)) != 0 && base <= VT_NULL {
            return DISP_E_BADVARTYPE;
        }
        if base != 15 {
            return crate::types::S_OK;
        }
    }
    DISP_E_BADVARTYPE
}

pub unsafe extern "win64" fn VariantInit(v: *mut u8) {
    if !v.is_null() {
        std::ptr::write_bytes(v, 0, 24);
    }
}

/// VARIANT: frees BSTRs and owned SAFEARRAYs, destroys VT_RECORD via IRecordInfo,
/// and releases IUnknown/IDispatch via vtable slot 2. Never frees VT_BYREF payloads.
/// Based on Wine 11.23 `dlls/oleaut32/variant.c` (`VariantClear`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn VariantClear(v: *mut u8) -> i32 {
    if v.is_null() {
        return crate::types::S_OK;
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    if vt != VT_SAFEARRAY {
        let valid = variant_validate_type(vt);
        if valid != crate::types::S_OK {
            return valid;
        }
    }
    if (vt & VT_BYREF) == 0 {
        if (vt & VT_ARRAY) != 0 || vt == VT_SAFEARRAY {
            let psa = std::ptr::read_unaligned(v.add(8) as *const *mut u8);
            if !psa.is_null() {
                let hr = SafeArrayDestroy(psa);
                if hr != crate::types::S_OK {
                    return hr;
                }
            }
        } else {
            match vt {
                VT_BSTR => SysFreeString(std::ptr::read_unaligned(v.add(8) as *const *mut u16)),
                VT_DISPATCH | VT_UNKNOWN => {
                    let obj = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                    if !obj.is_null() {
                        crate::com::com_call_release(obj);
                    }
                }
                VT_RECORD => {
                    let pv_rec = std::ptr::read_unaligned(v.add(8) as *const *mut c_void);
                    let rec_info = std::ptr::read_unaligned(v.add(16) as *const *mut c_void);
                    if !rec_info.is_null() {
                        if !pv_rec.is_null() {
                            let _ = crate::com::com_call_slot(
                                rec_info,
                                IRECORDINFO_RECORD_DESTROY,
                                pv_rec as u64,
                                0,
                                0,
                            );
                        }
                        crate::com::com_call_release(rec_info);
                    }
                }
                _ => {}
            }
        }
    }
    std::ptr::write_bytes(v, 0, 24);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetDim(psa: *const u16) -> u32 {
    if psa.is_null() {
        0
    } else {
        std::ptr::read_unaligned(psa) as u32
    }
}

pub unsafe extern "win64" fn SysReAllocString(pbstr: *mut *mut u16, s: *const u16) -> i32 {
    if pbstr.is_null() {
        return 0;
    }
    let old = std::ptr::read_unaligned(pbstr);
    let new = SysAllocString(s);
    if !old.is_null() {
        SysFreeString(old);
    }
    std::ptr::write_unaligned(pbstr, new);
    1
}

pub unsafe extern "win64" fn SysReAllocStringLen(pbstr: *mut *mut u16, s: *const u16, n: u32) -> i32 {
    if pbstr.is_null() {
        return 0;
    }
    let old = std::ptr::read_unaligned(pbstr);
    let new = SysAllocStringLen(s, n);
    if !old.is_null() {
        SysFreeString(old);
    }
    std::ptr::write_unaligned(pbstr, new);
    1
}

unsafe fn copy_bstr(s: *const u16) -> Result<*mut u16, i32> {
    if s.is_null() {
        return Ok(std::ptr::null_mut());
    }
    let bytes = SysStringByteLen(s as *mut u16);
    let dup = SysAllocStringByteLen(s as *const u8, bytes);
    if dup.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(dup)
    }
}

unsafe fn copy_record_into(out: &mut [u8; 24], pv_rec: *mut c_void, rec_info: *mut c_void) -> i32 {
    if rec_info.is_null() {
        if !pv_rec.is_null() {
            return DISP_E_BADVARTYPE;
        }
        std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_RECORD);
        return crate::types::S_OK;
    }
    let new_rec = if pv_rec.is_null() {
        std::ptr::null_mut()
    } else {
        let Some(raw) = crate::com::com_call_slot_raw(rec_info, IRECORDINFO_RECORD_CREATE, &[]) else {
            return DISP_E_BADVARTYPE;
        };
        let created = raw as *mut c_void;
        if created.is_null() {
            return E_OUTOFMEMORY;
        }
        let hr = crate::com::com_call_slot(
            rec_info,
            IRECORDINFO_RECORD_COPY,
            pv_rec as u64,
            created as u64,
            0,
        );
        if hr < 0 {
            let _ = crate::com::com_call_slot(
                rec_info,
                IRECORDINFO_RECORD_DESTROY,
                created as u64,
                0,
                0,
            );
            return hr;
        }
        created
    };
    crate::com::com_call_add_ref(rec_info);
    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_RECORD);
    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut c_void, new_rec);
    std::ptr::write_unaligned(out.as_mut_ptr().add(16) as *mut *mut c_void, rec_info);
    crate::types::S_OK
}

unsafe fn variant_copy_into_buf(out: &mut [u8; 24], src: *const u8) -> i32 {
    *out = [0u8; 24];
    let vt = std::ptr::read_unaligned(src as *const u16);

    if (vt & VT_BYREF) != 0 {
        // VT_BYREF: copy pointer without taking ownership.
        std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
        return crate::types::S_OK;
    }

    if (vt & VT_ARRAY) != 0 {
        std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
        let psa = std::ptr::read_unaligned(src.add(8) as *const *const u8);
        let mut dup: *mut u8 = std::ptr::null_mut();
        if !psa.is_null() {
            let hr = SafeArrayCopy(psa, &mut dup);
            if hr != crate::types::S_OK {
                *out = [0u8; 24];
                return hr;
            }
        }
        std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u8, dup);
        return crate::types::S_OK;
    }

    match vt {
        VT_BSTR => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            let s = std::ptr::read_unaligned(src.add(8) as *const *const u16);
            match copy_bstr(s) {
                Ok(dup) => {
                    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u16, dup);
                    crate::types::S_OK
                }
                Err(hr) => {
                    *out = [0u8; 24];
                    hr
                }
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            let obj = std::ptr::read_unaligned(src.add(8) as *const *mut c_void);
            if !obj.is_null() {
                crate::com::com_call_add_ref(obj);
            }
            crate::types::S_OK
        }
        VT_RECORD => {
            let pv_rec = std::ptr::read_unaligned(src.add(8) as *const *mut c_void);
            let rec_info = std::ptr::read_unaligned(src.add(16) as *const *mut c_void);
            copy_record_into(out, pv_rec, rec_info)
        }
        _ => {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), 24);
            crate::types::S_OK
        }
    }
}

pub unsafe extern "win64" fn VariantCopy(dst: *mut u8, src: *const u8) -> i32 {
    if dst.is_null() || src.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let src_vt = std::ptr::read_unaligned(src as *const u16);
    let valid = variant_validate_type(src_vt);
    if valid != crate::types::S_OK {
        return valid;
    }
    if dst as *const u8 == src {
        return crate::types::S_OK;
    }
    let mut tmp = [0u8; 24];
    let hr = variant_copy_into_buf(&mut tmp, src);
    if hr != crate::types::S_OK {
        return hr;
    }
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(tmp.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, 24);
    crate::types::S_OK
}

unsafe fn variant_copy_ind_into_buf(out: &mut [u8; 24], src: *const u8, depth: u8) -> i32 {
    if depth > 8 {
        return crate::types::E_INVALIDARG;
    }
    *out = [0u8; 24];
    let vt = std::ptr::read_unaligned(src as *const u16);
    if (vt & VT_BYREF) == 0 {
        return variant_copy_into_buf(out, src);
    }

    let inner_vt = vt & !VT_BYREF;
    let ref_ptr = std::ptr::read_unaligned(src.add(8) as *const *const u8);

    if inner_vt == VT_VARIANT {
        if ref_ptr.is_null() {
            return crate::types::E_INVALIDARG;
        }
        // Per Windows semantics, a VT_BYREF|VT_VARIANT cannot point to another VT_BYREF|VT_VARIANT.
        let nested_vt = std::ptr::read_unaligned(ref_ptr as *const u16);
        if nested_vt == (VT_BYREF | VT_VARIANT) {
            return crate::types::E_INVALIDARG;
        }
        return variant_copy_ind_into_buf(out, ref_ptr, depth + 1);
    }

    if (inner_vt & VT_ARRAY) != 0 {
        if ref_ptr.is_null() {
            return crate::types::E_INVALIDARG;
        }
        let psa = std::ptr::read_unaligned(ref_ptr as *const *const u8);
        let mut dup: *mut u8 = std::ptr::null_mut();
        if !psa.is_null() {
            let hr = SafeArrayCopy(psa, &mut dup);
            if hr != crate::types::S_OK {
                return hr;
            }
        }
        std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
        std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u8, dup);
        return crate::types::S_OK;
    }

    match inner_vt {
        VT_BSTR => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            let s = std::ptr::read_unaligned(ref_ptr as *const *const u16);
            match copy_bstr(s) {
                Ok(dup) => {
                    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_BSTR);
                    std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut u16, dup);
                    crate::types::S_OK
                }
                Err(hr) => hr,
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            let obj = std::ptr::read_unaligned(ref_ptr as *const *mut c_void);
            if !obj.is_null() {
                crate::com::com_call_add_ref(obj);
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::write_unaligned(out.as_mut_ptr().add(8) as *mut *mut c_void, obj);
            crate::types::S_OK
        }
        VT_RECORD => {
            let rec_info = std::ptr::read_unaligned(src.add(16) as *const *mut c_void);
            copy_record_into(out, ref_ptr as *mut c_void, rec_info)
        }
        VT_DECIMAL => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr(), 16);
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, VT_DECIMAL);
            crate::types::S_OK
        }
        VT_I1 | VT_UI1 => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            out[8] = std::ptr::read_unaligned(ref_ptr);
            crate::types::S_OK
        }
        VT_I2 | VT_UI2 | VT_BOOL => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 2);
            crate::types::S_OK
        }
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 4);
            crate::types::S_OK
        }
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE => {
            if ref_ptr.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, inner_vt);
            std::ptr::copy_nonoverlapping(ref_ptr, out.as_mut_ptr().add(8), 8);
            crate::types::S_OK
        }
        _ => DISP_E_BADVARTYPE,
    }
}

pub unsafe extern "win64" fn VariantCopyInd(dst: *mut u8, src: *const u8) -> i32 {
    if dst.is_null() || src.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let vt = std::ptr::read_unaligned(src as *const u16);
    if (vt & VT_BYREF) == 0 {
        return VariantCopy(dst, src);
    }
    let mut tmp = [0u8; 24];
    let hr = variant_copy_ind_into_buf(&mut tmp, src, 0);
    if hr != crate::types::S_OK {
        return hr;
    }
    // Note: if dst == src, src was VT_BYREF so clearing dst does not free the pointed-to data
    // (which we already deep-copied/AddRef'd into `tmp`).
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(tmp.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, 24);
    crate::types::S_OK
}

// ---------------------------------------------------------------------------
// `VariantChangeType` / `VariantChangeTypeEx`
// Based on Wine 11.23 `dlls/oleaut32/variant.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct DecVal {
    neg: bool,
    scale: u8,
    mantissa: u128, // 96-bit unsigned integer (max = 2^96 - 1)
}

const DEC_MAX_MANTISSA: u128 = (1u128 << 96) - 1;

impl DecVal {
    const ZERO: Self = Self { neg: false, scale: 0, mantissa: 0 };

    unsafe fn read_from_variant(v: *const u8) -> Result<Self, i32> {
        let scale = std::ptr::read_unaligned(v.add(2));
        let sign = std::ptr::read_unaligned(v.add(3));
        if scale > 28 || (sign & !0x80) != 0 {
            return Err(crate::types::E_INVALIDARG);
        }
        let hi32 = std::ptr::read_unaligned(v.add(4) as *const u32) as u128;
        let lo64 = std::ptr::read_unaligned(v.add(8) as *const u64) as u128;
        let mantissa = (hi32 << 64) | lo64;
        Ok(Self { neg: (sign & 0x80) != 0 && mantissa != 0, scale, mantissa })
    }

    unsafe fn write_to_variant(self, v: *mut u8) {
        std::ptr::write_bytes(v, 0, 24);
        std::ptr::write_unaligned(v as *mut u16, VT_DECIMAL);
        std::ptr::write_unaligned(v.add(2), self.scale);
        std::ptr::write_unaligned(v.add(3), if self.neg && self.mantissa != 0 { 0x80 } else { 0 });
        std::ptr::write_unaligned(v.add(4) as *mut u32, (self.mantissa >> 64) as u32);
        std::ptr::write_unaligned(v.add(8) as *mut u64, self.mantissa as u64);
    }

    fn from_i64(n: i64) -> Self {
        Self { neg: n < 0, scale: 0, mantissa: n.unsigned_abs() as u128 }
    }

    fn from_u64(n: u64) -> Self {
        Self { neg: false, scale: 0, mantissa: n as u128 }
    }

    fn from_cy(cy: i64) -> Self {
        Self { neg: cy < 0, scale: 4, mantissa: cy.unsigned_abs() as u128 }
    }

    fn from_f64(f: f64) -> Result<Self, i32> {
        if !f.is_finite() {
            return Err(DISP_E_OVERFLOW);
        }
        if f == 0.0 {
            return Ok(Self::ZERO);
        }
        // Format at 15 significant digits and parse exactly so decimal representation matches OLE.
        let s = format!("{:.15e}", f);
        Self::parse_str(&s)
    }

    fn to_f64(self) -> f64 {
        if self.mantissa == 0 {
            return 0.0;
        }
        let mut val = self.mantissa as f64;
        if self.scale > 0 {
            val /= 10f64.powi(self.scale as i32);
        }
        if self.neg { -val } else { val }
    }

    fn div_pow10_ties_even(mantissa: u128, drop_digits: u8) -> u128 {
        if drop_digits == 0 || mantissa == 0 {
            return mantissa;
        }
        let mut q = mantissa;
        let mut rem_nonzero_below = false;
        let mut last_digit = 0u128;
        for step in 0..drop_digits {
            if step > 0 && last_digit != 0 {
                rem_nonzero_below = true;
            }
            last_digit = q % 10;
            q /= 10;
        }
        let round_up = last_digit > 5
            || (last_digit == 5 && (rem_nonzero_below || (q & 1) == 1));
        if round_up { q + 1 } else { q }
    }

    fn to_i128_rounded(self) -> i128 {
        let mag = Self::div_pow10_ties_even(self.mantissa, self.scale) as i128;
        if self.neg { -mag } else { mag }
    }

    fn to_cy(self) -> Result<i64, i32> {
        let scaled = if self.scale == 4 {
            self.mantissa
        } else if self.scale < 4 {
            let factor = 10u128.pow((4 - self.scale) as u32);
            self.mantissa.checked_mul(factor).ok_or(DISP_E_OVERFLOW)?
        } else {
            Self::div_pow10_ties_even(self.mantissa, self.scale - 4)
        };
        if self.neg {
            if scaled == (i64::MIN as i128).unsigned_abs() {
                Ok(i64::MIN)
            } else if scaled <= i64::MAX as u128 {
                Ok(-(scaled as i64))
            } else {
                Err(DISP_E_OVERFLOW)
            }
        } else if scaled <= i64::MAX as u128 {
            Ok(scaled as i64)
        } else {
            Err(DISP_E_OVERFLOW)
        }
    }

    fn format_str(self) -> String {
        if self.mantissa == 0 {
            return "0".into();
        }
        let digits = self.mantissa.to_string();
        let mut out = String::new();
        if self.neg {
            out.push('-');
        }
        let sc = self.scale as usize;
        if sc == 0 {
            out.push_str(&digits);
        } else if digits.len() <= sc {
            out.push_str("0.");
            for _ in 0..(sc - digits.len()) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let split = digits.len() - sc;
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        }
        if sc > 0 {
            while out.ends_with('0') {
                out.pop();
            }
            if out.ends_with('.') {
                out.pop();
            }
        }
        out
    }

    fn parse_str(raw: &str) -> Result<Self, i32> {
        let mut s = raw.trim();
        if s.is_empty() {
            return Err(DISP_E_TYPEMISMATCH);
        }
        let mut neg = false;
        if let Some(rest) = s.strip_prefix('-') {
            neg = true;
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('+') {
            s = rest.trim_start();
        }
        let (mant_part, exp_val) = if let Some(pos) = s.find(['e', 'E']) {
            let e = s[pos + 1..].trim().parse::<i32>().map_err(|_| DISP_E_TYPEMISMATCH)?;
            (&s[..pos], e)
        } else {
            (s, 0i32)
        };
        let mut digits = String::new();
        let mut frac_digits: i32 = 0;
        let mut seen_dot = false;
        let mut seen_digit = false;
        for ch in mant_part.chars() {
            if ch == '.' {
                if seen_dot {
                    return Err(DISP_E_TYPEMISMATCH);
                }
                seen_dot = true;
            } else if ch.is_ascii_digit() {
                seen_digit = true;
                digits.push(ch);
                if seen_dot {
                    frac_digits += 1;
                }
            } else {
                return Err(DISP_E_TYPEMISMATCH);
            }
        }
        if !seen_digit {
            return Err(DISP_E_TYPEMISMATCH);
        }
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Ok(Self::ZERO);
        }
        let mut scale = frac_digits - exp_val;
        let mut sig: Vec<u8> = trimmed.bytes().map(|b| b - b'0').collect();
        while scale < 0 {
            sig.push(0);
            scale += 1;
            if sig.len() > 30 {
                return Err(DISP_E_OVERFLOW);
            }
        }
        // Fit into 96-bit mantissa & scale <= 28 by rounding trailing fractional digits.
        let mut mant: u128 = 0;
        let mut i = 0usize;
        while i < sig.len() {
            let d = sig[i] as u128;
            if let Some(next) = mant.checked_mul(10).and_then(|m| m.checked_add(d)) {
                if next <= DEC_MAX_MANTISSA {
                    mant = next;
                    i += 1;
                    continue;
                }
            }
            // Out of mantissa space; drop remaining digits if they are fractional.
            let remaining = (sig.len() - i) as i32;
            if scale < remaining {
                return Err(DISP_E_OVERFLOW);
            }
            let next_d = sig[i];
            let tail_nz = sig[i + 1..].iter().any(|&x| x != 0);
            if next_d > 5 || (next_d == 5 && (tail_nz || (mant & 1) == 1)) {
                mant = mant.checked_add(1).ok_or(DISP_E_OVERFLOW)?;
                if mant > DEC_MAX_MANTISSA {
                    return Err(DISP_E_OVERFLOW);
                }
            }
            scale -= remaining;
            break;
        }
        if scale > 28 {
            let drop = (scale - 28) as u8;
            mant = Self::div_pow10_ties_even(mant, drop);
            scale = 28;
        }
        while scale > 0 && mant % 10 == 0 {
            mant /= 10;
            scale -= 1;
        }
        Ok(Self { neg: neg && mant != 0, scale: scale as u8, mantissa: mant })
    }
}

enum CoercedVal {
    Empty,
    I64(i64),
    U64(u64),
    F64(f64),
    Cy(i64),
    Date(f64),
    Dec(DecVal),
    Bool(i16),
    Str(String),
}

unsafe fn read_bstr_string(bstr: *const u16) -> String {
    if bstr.is_null() {
        return String::new();
    }
    let len = SysStringLen(bstr as *mut u16) as usize;
    let mut units = Vec::with_capacity(len);
    for i in 0..len {
        units.push(std::ptr::read_unaligned(bstr.add(i)));
    }
    String::from_utf16_lossy(&units)
}

unsafe fn read_variant_value(src: *const u8, vt: u16) -> Result<CoercedVal, i32> {
    let p = src.add(8);
    match vt {
        VT_EMPTY => Ok(CoercedVal::Empty),
        VT_I1 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i8) as i64)),
        VT_UI1 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p) as u64)),
        VT_I2 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i16) as i64)),
        VT_UI2 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u16) as u64)),
        VT_I4 | VT_INT => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i32) as i64)),
        VT_UI4 | VT_UINT => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u32) as u64)),
        VT_I8 => Ok(CoercedVal::I64(std::ptr::read_unaligned(p as *const i64))),
        VT_UI8 => Ok(CoercedVal::U64(std::ptr::read_unaligned(p as *const u64))),
        VT_R4 => Ok(CoercedVal::F64(std::ptr::read_unaligned(p as *const f32) as f64)),
        VT_R8 => Ok(CoercedVal::F64(std::ptr::read_unaligned(p as *const f64))),
        VT_CY => Ok(CoercedVal::Cy(std::ptr::read_unaligned(p as *const i64))),
        VT_DATE => Ok(CoercedVal::Date(std::ptr::read_unaligned(p as *const f64))),
        VT_DECIMAL => Ok(CoercedVal::Dec(DecVal::read_from_variant(src)?)),
        VT_BOOL => Ok(CoercedVal::Bool(std::ptr::read_unaligned(p as *const i16))),
        VT_BSTR => {
            let bstr = std::ptr::read_unaligned(p as *const *const u16);
            Ok(CoercedVal::Str(read_bstr_string(bstr)))
        }
        _ => Err(DISP_E_TYPEMISMATCH),
    }
}

/// Parse VB/OLE Automation `&H` hex or `&O` octal prefix if present.
fn parse_ole_radix_i128(s: &str) -> Option<Result<i128, i32>> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(
            u64::from_str_radix(rest, 16)
                .map(|u| u as i64 as i128)
                .map_err(|_| DISP_E_OVERFLOW),
        );
    }
    if let Some(rest) = t.strip_prefix("&O").or_else(|| t.strip_prefix("&o")) {
        if rest.is_empty() || !rest.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(
            u64::from_str_radix(rest, 8)
                .map(|u| u as i64 as i128)
                .map_err(|_| DISP_E_OVERFLOW),
        );
    }
    None
}

fn parse_ole_radix_u64(s: &str) -> Option<Result<u64, i32>> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(u64::from_str_radix(rest, 16).map_err(|_| DISP_E_OVERFLOW));
    }
    if let Some(rest) = t.strip_prefix("&O").or_else(|| t.strip_prefix("&o")) {
        if rest.is_empty() || !rest.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return Some(Err(DISP_E_TYPEMISMATCH));
        }
        return Some(u64::from_str_radix(rest, 8).map_err(|_| DISP_E_OVERFLOW));
    }
    None
}

fn coerced_to_i64(v: &CoercedVal) -> Result<i64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => Ok(*n),
        CoercedVal::U64(n) => i64::try_from(*n).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::F64(f) | CoercedVal::Date(f) => {
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            let r = f.round_ties_even();
            if r < i64::MIN as f64 || r >= (i64::MAX as f64) {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(r as i64)
        }
        CoercedVal::Cy(c) => {
            let rounded = DecVal::from_cy(*c).to_i128_rounded();
            i64::try_from(rounded).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::Dec(d) => i64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::Bool(b) => Ok(if *b != 0 { -1 } else { 0 }),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_i128(s) {
                return r.and_then(|n| i64::try_from(n).map_err(|_| DISP_E_OVERFLOW));
            }
            let d = DecVal::parse_str(s)?;
            i64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW)
        }
    }
}

fn coerced_to_u64(v: &CoercedVal) -> Result<u64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => u64::try_from(*n).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::U64(n) => Ok(*n),
        CoercedVal::F64(f) | CoercedVal::Date(f) => {
            if !f.is_finite() || *f < 0.0 || *f >= (u64::MAX as f64) {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(f.round_ties_even() as u64)
        }
        CoercedVal::Cy(c) => {
            let rounded = DecVal::from_cy(*c).to_i128_rounded();
            u64::try_from(rounded).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::Dec(d) => u64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW),
        CoercedVal::Bool(b) => Ok(if *b != 0 { u64::MAX } else { 0 }),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_u64(s) {
                return r;
            }
            let d = DecVal::parse_str(s)?;
            u64::try_from(d.to_i128_rounded()).map_err(|_| DISP_E_OVERFLOW)
        }
    }
}

fn coerced_to_f64(v: &CoercedVal) -> Result<f64, i32> {
    match v {
        CoercedVal::Empty => Ok(0.0),
        CoercedVal::I64(n) => Ok(*n as f64),
        CoercedVal::U64(n) => Ok(*n as f64),
        CoercedVal::F64(f) | CoercedVal::Date(f) => Ok(*f),
        CoercedVal::Cy(c) => Ok(*c as f64 / 10_000.0),
        CoercedVal::Dec(d) => Ok(d.to_f64()),
        CoercedVal::Bool(b) => Ok(if *b != 0 { -1.0 } else { 0.0 }),
        CoercedVal::Str(s) => {
            if let Some(r) = parse_ole_radix_i128(s) {
                return r.map(|n| n as f64);
            }
            let t = s.trim();
            if t.is_empty() {
                return Err(DISP_E_TYPEMISMATCH);
            }
            let f = t.parse::<f64>().map_err(|_| DISP_E_TYPEMISMATCH)?;
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(f)
        }
    }
}

fn coerced_to_cy(v: &CoercedVal) -> Result<i64, i32> {
    match v {
        CoercedVal::Empty => Ok(0),
        CoercedVal::I64(n) => n.checked_mul(10_000).ok_or(DISP_E_OVERFLOW),
        CoercedVal::U64(n) => {
            let scaled = (*n as u128).checked_mul(10_000).ok_or(DISP_E_OVERFLOW)?;
            i64::try_from(scaled).map_err(|_| DISP_E_OVERFLOW)
        }
        CoercedVal::F64(f) | CoercedVal::Date(f) => {
            if !f.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            let scaled = (f * 10_000.0).round_ties_even();
            if scaled < i64::MIN as f64 || scaled >= i64::MAX as f64 {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(scaled as i64)
        }
        CoercedVal::Cy(c) => Ok(*c),
        CoercedVal::Dec(d) => d.to_cy(),
        CoercedVal::Bool(b) => Ok(if *b != 0 { -10_000 } else { 0 }),
        CoercedVal::Str(s) => {
            let cleaned = s.trim().trim_start_matches('$').trim();
            DecVal::parse_str(cleaned)?.to_cy()
        }
    }
}

fn coerced_to_decimal(v: &CoercedVal) -> Result<DecVal, i32> {
    match v {
        CoercedVal::Empty => Ok(DecVal::ZERO),
        CoercedVal::I64(n) => Ok(DecVal::from_i64(*n)),
        CoercedVal::U64(n) => Ok(DecVal::from_u64(*n)),
        CoercedVal::F64(f) | CoercedVal::Date(f) => DecVal::from_f64(*f),
        CoercedVal::Cy(c) => Ok(DecVal::from_cy(*c)),
        CoercedVal::Dec(d) => Ok(*d),
        CoercedVal::Bool(b) => Ok(DecVal::from_i64(if *b != 0 { -1 } else { 0 })),
        CoercedVal::Str(s) => DecVal::parse_str(s),
    }
}

unsafe fn format_ole_date(d: f64) -> Result<String, i32> {
    let mut st = [0u16; 8];
    if variant_time_to_system_time_impl(d, st.as_mut_ptr()) == 0 {
        return Err(DISP_E_OVERFLOW);
    }
    let (year, month, day, hour, min, sec) = (st[0], st[1], st[3], st[4], st[5], st[6]);
    let has_date = d.trunc() != 0.0;
    let has_time = hour != 0 || min != 0 || sec != 0;
    if has_date && !has_time {
        Ok(format!("{month}/{day}/{year:04}"))
    } else if !has_date {
        let (h12, ampm) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
        };
        Ok(format!("{h12}:{min:02}:{sec:02} {ampm}"))
    } else {
        let (h12, ampm) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            _ => (hour - 12, "PM"),
        };
        Ok(format!("{month}/{day}/{year:04} {h12}:{min:02}:{sec:02} {ampm}"))
    }
}

unsafe fn parse_ole_date_str(raw: &str) -> Result<f64, i32> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    let (mut year, mut month, mut day) = (1899u16, 12u16, 30u16);
    let (mut hour, mut min, mut sec) = (0u16, 0u16, 0u16);
    let mut got_date = false;
    let mut got_time = false;
    let mut ampm: Option<&str> = None;

    for tok in parts {
        let up = tok.to_ascii_uppercase();
        if up == "AM" || up == "PM" {
            ampm = Some(if up == "PM" { "PM" } else { "AM" });
            continue;
        }
        if tok.contains('-') {
            let dp: Vec<&str> = tok.split('-').collect();
            if dp.len() == 3 {
                let a = dp[0].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                let b = dp[1].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                let c = dp[2].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                if dp[0].len() == 4 {
                    year = a;
                    month = b;
                    day = c;
                } else {
                    month = a;
                    day = b;
                    year = c;
                }
                got_date = true;
                continue;
            }
            return Err(DISP_E_TYPEMISMATCH);
        }
        if tok.contains('/') {
            let dp: Vec<&str> = tok.split('/').collect();
            if dp.len() == 3 {
                month = dp[0].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                day = dp[1].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                year = dp[2].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                got_date = true;
                continue;
            }
            return Err(DISP_E_TYPEMISMATCH);
        }
        if tok.contains(':') {
            let tp: Vec<&str> = tok.split(':').collect();
            if tp.len() == 2 || tp.len() == 3 {
                hour = tp[0].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                min = tp[1].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?;
                sec = if tp.len() == 3 {
                    tp[2].parse::<u16>().map_err(|_| DISP_E_TYPEMISMATCH)?
                } else {
                    0
                };
                got_time = true;
                continue;
            }
            return Err(DISP_E_TYPEMISMATCH);
        }
        return Err(DISP_E_TYPEMISMATCH);
    }

    if !got_date && !got_time {
        return Err(DISP_E_TYPEMISMATCH);
    }
    if let Some(ap) = ampm {
        if !got_time || hour == 0 || hour > 12 {
            return Err(DISP_E_TYPEMISMATCH);
        }
        if ap == "AM" && hour == 12 {
            hour = 0;
        } else if ap == "PM" && hour < 12 {
            hour += 12;
        }
    }
    let st: [u16; 8] = [year, month, 0, day, hour, min, sec, 0];
    let mut dt = 0.0f64;
    if SystemTimeToVariantTime(st.as_ptr(), &mut dt) == 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(dt)
}

unsafe fn coerced_to_date(v: &CoercedVal) -> Result<f64, i32> {
    let dt = match v {
        CoercedVal::Str(s) => parse_ole_date_str(s)?,
        other => coerced_to_f64(other)?,
    };
    if !dt.is_finite() || dt < OLE_MIN_DAY as f64 || dt >= (OLE_MAX_DAY + 1) as f64 {
        return Err(DISP_E_OVERFLOW);
    }
    Ok(dt)
}

fn coerced_to_bool(v: &CoercedVal) -> Result<bool, i32> {
    match v {
        CoercedVal::Empty => Ok(false),
        CoercedVal::I64(n) => Ok(*n != 0),
        CoercedVal::U64(n) => Ok(*n != 0),
        CoercedVal::F64(f) | CoercedVal::Date(f) => Ok(*f != 0.0),
        CoercedVal::Cy(c) => Ok(*c != 0),
        CoercedVal::Dec(d) => Ok(d.mantissa != 0),
        CoercedVal::Bool(b) => Ok(*b != 0),
        CoercedVal::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "#true#" => Ok(true),
            "false" | "#false#" => Ok(false),
            other => {
                if let Some(r) = parse_ole_radix_i128(other) {
                    return r.map(|n| n != 0);
                }
                other
                    .parse::<f64>()
                    .map(|f| f != 0.0)
                    .map_err(|_| DISP_E_TYPEMISMATCH)
            }
        },
    }
}

unsafe fn coerced_to_string(v: &CoercedVal, flags: u16) -> Result<String, i32> {
    match v {
        CoercedVal::Empty => Ok(String::new()),
        CoercedVal::I64(n) => Ok(n.to_string()),
        CoercedVal::U64(n) => Ok(n.to_string()),
        CoercedVal::F64(f) => Ok(f.to_string()),
        CoercedVal::Cy(c) => Ok(DecVal::from_cy(*c).format_str()),
        CoercedVal::Date(d) => format_ole_date(*d),
        CoercedVal::Dec(d) => Ok(d.format_str()),
        CoercedVal::Bool(b) => {
            if (flags & (VARIANT_ALPHABOOL | VARIANT_LOCALBOOL)) != 0 {
                Ok(if *b != 0 { "True".into() } else { "False".into() })
            } else {
                Ok(b.to_string())
            }
        }
        CoercedVal::Str(s) => Ok(s.clone()),
    }
}

/// Based on Wine 11.23 `dlls/oleaut32/variant.c` (`VariantChangeTypeEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn VariantChangeTypeEx(
    dst: *mut u8,
    src: *const u8,
    _lcid: u32,
    flags: u16,
    vt: u16,
) -> i32 {
    if dst.is_null() || src.is_null() {
        return crate::types::E_INVALIDARG;
    }
    if (vt & VT_BYREF) != 0 {
        return DISP_E_BADVARTYPE;
    }
    let valid_dst = variant_validate_type(vt);
    if valid_dst != crate::types::S_OK {
        return valid_dst;
    }
    let raw_src_vt = std::ptr::read_unaligned(src as *const u16);
    let valid_src = variant_validate_type(raw_src_vt);
    if valid_src != crate::types::S_OK {
        return valid_src;
    }

    // Dereference `VT_BYREF` source first (Wine calls `VariantCopyInd` into a temporary).
    let mut deref_buf = [0u8; 24];
    let mut has_deref = false;
    let eff_src = if (raw_src_vt & VT_BYREF) != 0 {
        let hr = variant_copy_ind_into_buf(&mut deref_buf, src, 0);
        if hr != crate::types::S_OK {
            return hr;
        }
        has_deref = true;
        deref_buf.as_ptr()
    } else {
        src
    };

    let cleanup_deref = |buf: &mut [u8; 24], owned: bool| {
        if owned {
            let _ = VariantClear(buf.as_mut_ptr());
        }
    };

    let cur_vt = std::ptr::read_unaligned(eff_src as *const u16);
    if cur_vt == vt {
        if has_deref {
            let clr_hr = VariantClear(dst);
            if clr_hr != crate::types::S_OK {
                cleanup_deref(&mut deref_buf, true);
                return clr_hr;
            }
            std::ptr::copy_nonoverlapping(deref_buf.as_ptr(), dst, 24);
            return crate::types::S_OK;
        }
        return VariantCopy(dst, src);
    }
    if vt == VT_EMPTY {
        cleanup_deref(&mut deref_buf, has_deref);
        return VariantClear(dst);
    }
    if cur_vt == VT_NULL {
        cleanup_deref(&mut deref_buf, has_deref);
        return DISP_E_TYPEMISMATCH;
    }

    // Build converted 24-byte VARIANT in a local buffer first so `dst == src` is safe.
    let mut out = [0u8; 24];
    std::ptr::write_unaligned(out.as_mut_ptr() as *mut u16, vt);
    let payload = out.as_mut_ptr().add(8);

    // Special conversions: `(VT_ARRAY | VT_UI1) <-> VT_BSTR` and `VT_UNKNOWN <-> VT_DISPATCH`.
    let conv: Result<(), i32> = if cur_vt == (VT_ARRAY | VT_UI1) && vt == VT_BSTR {
        let psa = std::ptr::read_unaligned(eff_src.add(8) as *const *mut u8);
        let mut bstr: *mut u16 = std::ptr::null_mut();
        let hr = BstrFromVector(psa, &mut bstr);
        if hr == crate::types::S_OK {
            std::ptr::write_unaligned(payload as *mut *mut u16, bstr);
            Ok(())
        } else {
            Err(hr)
        }
    } else if cur_vt == VT_BSTR && vt == (VT_ARRAY | VT_UI1) {
        let bstr = std::ptr::read_unaligned(eff_src.add(8) as *const *mut u16);
        let mut psa: *mut u8 = std::ptr::null_mut();
        let hr = VectorFromBstr(bstr, &mut psa);
        if hr == crate::types::S_OK {
            std::ptr::write_unaligned(payload as *mut *mut u8, psa);
            Ok(())
        } else {
            Err(hr)
        }
    } else if (vt == VT_UNKNOWN || vt == VT_DISPATCH)
        && (cur_vt == VT_UNKNOWN || cur_vt == VT_DISPATCH)
    {
        let obj = std::ptr::read_unaligned(eff_src.add(8) as *const *mut c_void);
        if obj.is_null() {
            std::ptr::write_unaligned(payload as *mut *mut c_void, std::ptr::null_mut());
            Ok(())
        } else {
            let target_iid = if vt == VT_DISPATCH {
                &crate::com::IID_IDispatch
            } else {
                &crate::com::IID_IUnknown
            };
            let mut queried: *mut c_void = std::ptr::null_mut();
            let hr = crate::com::com_call_qi(obj, target_iid, &mut queried);
            if hr >= 0 {
                std::ptr::write_unaligned(payload as *mut *mut c_void, queried);
                Ok(())
            } else {
                Err(DISP_E_TYPEMISMATCH)
            }
        }
    } else if (vt & VT_ARRAY) != 0 || (cur_vt & VT_ARRAY) != 0 {
        Err(DISP_E_TYPEMISMATCH)
    } else {
        match read_variant_value(eff_src, cur_vt) {
            Err(hr) => Err(hr),
            Ok(val) => match vt {
                VT_I1 => coerced_to_i64(&val)
                    .and_then(|n| i8::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload as *mut i8, n)),
                VT_UI1 => coerced_to_u64(&val)
                    .and_then(|n| u8::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload, n)),
                VT_I2 => coerced_to_i64(&val)
                    .and_then(|n| i16::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload as *mut i16, n)),
                VT_UI2 => coerced_to_u64(&val)
                    .and_then(|n| u16::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload as *mut u16, n)),
                VT_I4 | VT_INT => coerced_to_i64(&val)
                    .and_then(|n| i32::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload as *mut i32, n)),
                VT_UI4 | VT_UINT => coerced_to_u64(&val)
                    .and_then(|n| u32::try_from(n).map_err(|_| DISP_E_OVERFLOW))
                    .map(|n| std::ptr::write_unaligned(payload as *mut u32, n)),
                VT_I8 => coerced_to_i64(&val)
                    .map(|n| std::ptr::write_unaligned(payload as *mut i64, n)),
                VT_UI8 => coerced_to_u64(&val)
                    .map(|n| std::ptr::write_unaligned(payload as *mut u64, n)),
                VT_R4 => coerced_to_f64(&val).and_then(|f| {
                    if !f.is_finite() || f.abs() > f32::MAX as f64 {
                        Err(DISP_E_OVERFLOW)
                    } else {
                        std::ptr::write_unaligned(payload as *mut f32, f as f32);
                        Ok(())
                    }
                }),
                VT_R8 => coerced_to_f64(&val)
                    .map(|f| std::ptr::write_unaligned(payload as *mut f64, f)),
                VT_CY => coerced_to_cy(&val)
                    .map(|c| std::ptr::write_unaligned(payload as *mut i64, c)),
                VT_DATE => coerced_to_date(&val)
                    .map(|d| std::ptr::write_unaligned(payload as *mut f64, d)),
                VT_DECIMAL => coerced_to_decimal(&val).map(|d| d.write_to_variant(out.as_mut_ptr())),
                VT_BOOL => coerced_to_bool(&val).map(|b| {
                    let vb: i16 = if b { -1 } else { 0 };
                    std::ptr::write_unaligned(payload as *mut i16, vb);
                }),
                VT_BSTR => coerced_to_string(&val, flags).and_then(|s| {
                    let w: Vec<u16> = s.encode_utf16().collect();
                    let bstr = SysAllocStringLen(w.as_ptr(), w.len() as u32);
                    if bstr.is_null() {
                        Err(E_OUTOFMEMORY)
                    } else {
                        std::ptr::write_unaligned(payload as *mut *mut u16, bstr);
                        Ok(())
                    }
                }),
                _ => Err(DISP_E_TYPEMISMATCH),
            },
        }
    };

    cleanup_deref(&mut deref_buf, has_deref);
    if let Err(hr) = conv {
        return hr;
    }
    let clr_hr = VariantClear(dst);
    if clr_hr != crate::types::S_OK {
        let _ = VariantClear(out.as_mut_ptr());
        return clr_hr;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), dst, 24);
    crate::types::S_OK
}

pub unsafe extern "win64" fn VariantChangeType(
    dst: *mut u8,
    src: *const u8,
    flags: u16,
    vt: u16,
) -> i32 {
    VariantChangeTypeEx(dst, src, 0, flags, vt)
}

// ---------------------------------------------------------------------------
// `SafeArray*`, `VectorFromBstr`, `BstrFromVector`
// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (LGPL-2.1-or-later).
// ---------------------------------------------------------------------------

fn vt_elem_size(vt: u16) -> Option<u32> {
    match vt {
        VT_I1 | VT_UI1 => Some(1),
        VT_I2 | VT_BOOL | VT_UI2 => Some(2),
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => Some(4),
        VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_I8 | VT_UI8
        | VT_INT_PTR | VT_UINT_PTR => Some(8),
        VT_DECIMAL => Some(16),
        VT_VARIANT => Some(24),
        VT_RECORD => Some(32),
        _ => None,
    }
}

unsafe fn safearray_set_hidden_u32(psa: *mut u8, val: u32) {
    std::ptr::write_unaligned(psa.sub(4) as *mut u32, val);
}

unsafe fn safearray_get_hidden_u32(psa: *const u8) -> u32 {
    std::ptr::read_unaligned(psa.sub(4) as *const u32)
}

unsafe fn safearray_set_hidden_guid(psa: *mut u8, guid: &[u8; 16]) {
    std::ptr::copy_nonoverlapping(guid.as_ptr(), psa.sub(SAFEARRAY_HIDDEN_SIZE), 16);
}

unsafe fn safearray_get_hidden_guid(psa: *const u8) -> [u8; 16] {
    let mut out = [0u8; 16];
    std::ptr::copy_nonoverlapping(psa.sub(SAFEARRAY_HIDDEN_SIZE), out.as_mut_ptr(), 16);
    out
}

unsafe fn safearray_set_hidden_rec_info(psa: *mut u8, rec_info: *mut c_void) {
    std::ptr::write_unaligned(psa.sub(std::mem::size_of::<*mut c_void>()) as *mut *mut c_void, rec_info);
}

unsafe fn safearray_get_hidden_rec_info(psa: *const u8) -> *mut c_void {
    std::ptr::read_unaligned(psa.sub(std::mem::size_of::<*mut c_void>()) as *const *mut c_void)
}

unsafe fn safearray_free_desc(psa: *mut u8) {
    let prefixed = psa.sub(SAFEARRAY_HIDDEN_SIZE) as *mut c_void;
    if crate::heap::is_ours(prefixed) {
        crate::heap::free(prefixed);
    } else if crate::heap::is_ours(psa as *mut c_void) {
        crate::heap::free(psa as *mut c_void);
    }
}

unsafe fn safearray_total_elems(psa: *const u8) -> Option<usize> {
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    if dims == 0 {
        return Some(0);
    }
    let mut total: usize = 1;
    for i in 0..dims {
        let cnt = std::ptr::read_unaligned(psa.add(24 + i * 8) as *const u32) as usize;
        if cnt == 0 {
            return Some(0);
        }
        total = total.checked_mul(cnt)?;
    }
    Some(total)
}

unsafe fn safearray_set_features_for_vt(vt: u16, psa: *mut u8) {
    match vt {
        VT_DISPATCH => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEIID | FADF_DISPATCH);
            safearray_set_hidden_guid(psa, &crate::com::IID_IDispatch.to_bytes());
        }
        VT_UNKNOWN => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEIID | FADF_UNKNOWN);
            safearray_set_hidden_guid(psa, &crate::com::IID_IUnknown.to_bytes());
        }
        VT_RECORD => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_RECORD);
        }
        VT_BSTR => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE | FADF_BSTR);
            safearray_set_hidden_u32(psa, vt as u32);
        }
        VT_VARIANT => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE | FADF_VARIANT);
            safearray_set_hidden_u32(psa, vt as u32);
        }
        _ => {
            std::ptr::write_unaligned(psa.add(2) as *mut u16, FADF_HAVEVARTYPE);
            safearray_set_hidden_u32(psa, vt as u32);
        }
    }
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocDescriptor`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocDescriptor(dims: u32, ppsa_out: *mut *mut u8) -> i32 {
    if ppsa_out.is_null() {
        return crate::types::E_POINTER;
    }
    std::ptr::write_unaligned(ppsa_out, std::ptr::null_mut());
    if dims == 0 || dims >= 0x10000 {
        return crate::types::E_INVALIDARG;
    }
    let hdr_sz = 24 + (dims as usize) * 8;
    let raw = crate::heap::alloc(SAFEARRAY_HIDDEN_SIZE + hdr_sz, true) as *mut u8;
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let sa = raw.add(SAFEARRAY_HIDDEN_SIZE);
    std::ptr::write_unaligned(sa as *mut u16, dims as u16);
    std::ptr::write_unaligned(ppsa_out, sa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocDescriptorEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocDescriptorEx(
    vt: u16,
    dims: u32,
    ppsa_out: *mut *mut u8,
) -> i32 {
    let hr = SafeArrayAllocDescriptor(dims, ppsa_out);
    if hr != crate::types::S_OK {
        return hr;
    }
    let sa = std::ptr::read_unaligned(ppsa_out);
    safearray_set_features_for_vt(vt, sa);
    std::ptr::write_unaligned(sa.add(4) as *mut u32, vt_elem_size(vt).unwrap_or(0));
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayAllocData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayAllocData(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let Some(total) = safearray_total_elems(psa) else {
        return E_OUTOFMEMORY;
    };
    let Some(bytes) = total.checked_mul(elem_sz) else {
        return E_OUTOFMEMORY;
    };
    let data = if bytes > 0 {
        let p = crate::heap::alloc(bytes, true);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        p
    } else {
        std::ptr::null_mut()
    };
    std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, data);
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    std::ptr::write_unaligned(psa.add(2) as *mut u16, features & !FADF_DATADELETED);
    crate::types::S_OK
}

unsafe fn safearray_destroy_cells(psa: *mut u8, start_cell: usize) -> i32 {
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
    if data.is_null() || (features & FADF_DATADELETED) != 0 {
        return crate::types::S_OK;
    }
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let total = safearray_total_elems(psa).unwrap_or(0);
    if start_cell > total {
        return E_UNEXPECTED;
    }
    if (features & FADF_BSTR) != 0 && elem_sz == std::mem::size_of::<*mut u16>() {
        for i in start_cell..total {
            let slot = data.add(i * elem_sz) as *mut *mut u16;
            let b = std::ptr::read_unaligned(slot);
            if !b.is_null() {
                SysFreeString(b);
                std::ptr::write_unaligned(slot, std::ptr::null_mut());
            }
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && elem_sz == std::mem::size_of::<*mut c_void>()
    {
        for i in start_cell..total {
            let slot = data.add(i * elem_sz) as *mut *mut c_void;
            let obj = std::ptr::read_unaligned(slot);
            if !obj.is_null() {
                crate::com::com_call_release(obj);
                std::ptr::write_unaligned(slot, std::ptr::null_mut());
            }
        }
    } else if (features & FADF_VARIANT) != 0 && elem_sz == 24 {
        for i in start_cell..total {
            let _ = VariantClear(data.add(i * 24));
        }
    } else if (features & FADF_RECORD) != 0 && elem_sz > 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            for i in start_cell..total {
                let _ = crate::com::com_call_slot(
                    rec_info,
                    IRECORDINFO_RECORD_CLEAR,
                    data.add(i * elem_sz) as u64,
                    0,
                    0,
                );
            }
        }
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroyData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroyData(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = safearray_destroy_cells(psa, 0);
    if hr != crate::types::S_OK {
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
    if !data.is_null() && (features & (FADF_AUTO | FADF_STATIC | FADF_EMBEDDED)) == 0 {
        if crate::heap::is_ours(data) {
            crate::heap::free(data);
        }
        std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, std::ptr::null_mut());
    }
    std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_DATADELETED);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroyDescriptor`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroyDescriptor(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            safearray_set_hidden_rec_info(psa, std::ptr::null_mut());
            crate::com::com_call_release(rec_info);
        }
    }
    if (features & (FADF_AUTO | FADF_STATIC | FADF_EMBEDDED)) == 0 {
        safearray_free_desc(psa);
    }
    crate::types::S_OK
}

unsafe fn safearray_create_internal(
    vt: u16,
    dims: u32,
    bounds: *const u8,
    override_elem_sz: u32,
) -> *mut u8 {
    if dims == 0 || dims > 64 || bounds.is_null() {
        return std::ptr::null_mut();
    }
    let elem_sz = if override_elem_sz != 0 {
        override_elem_sz
    } else {
        match vt_elem_size(vt) {
            Some(sz) => sz,
            None => return std::ptr::null_mut(),
        }
    };
    let mut sa: *mut u8 = std::ptr::null_mut();
    if SafeArrayAllocDescriptorEx(vt, dims, &mut sa) != crate::types::S_OK || sa.is_null() {
        return std::ptr::null_mut();
    }
    std::ptr::write_unaligned(sa.add(4) as *mut u32, elem_sz);
    // Windows stores rgsabound in reverse order (dim 1 last, dim `dims` at index 0).
    for i in 0..dims as usize {
        let src_b = bounds.add(i * 8);
        let dst_b = sa.add(24 + (dims as usize - 1 - i) * 8);
        std::ptr::copy_nonoverlapping(src_b, dst_b, 8);
    }
    if SafeArrayAllocData(sa) != crate::types::S_OK {
        let _ = SafeArrayDestroyDescriptor(sa);
        return std::ptr::null_mut();
    }
    sa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreate`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreate(vt: u16, dims: u32, bounds: *const u8) -> *mut u8 {
    if vt == VT_RECORD {
        return std::ptr::null_mut();
    }
    safearray_create_internal(vt, dims, bounds, 0)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateEx(
    vt: u16,
    dims: u32,
    bounds: *const u8,
    pv_extra: *mut c_void,
) -> *mut u8 {
    let mut override_sz = 0u32;
    if vt == VT_RECORD {
        if pv_extra.is_null() {
            return std::ptr::null_mut();
        }
        let hr = crate::com::com_call_slot(
            pv_extra,
            IRECORDINFO_GET_SIZE,
            &mut override_sz as *mut u32 as u64,
            0,
            0,
        );
        if hr < 0 || override_sz == 0 {
            return std::ptr::null_mut();
        }
    }
    let psa = safearray_create_internal(vt, dims, bounds, override_sz);
    if psa.is_null() {
        return std::ptr::null_mut();
    }
    if !pv_extra.is_null() {
        match vt {
            VT_RECORD => {
                let _ = SafeArraySetRecordInfo(psa, pv_extra);
            }
            VT_UNKNOWN | VT_DISPATCH => {
                let _ = SafeArraySetIID(psa, pv_extra as *const u8);
            }
            _ => {}
        }
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateVector`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateVector(vt: u16, lbound: i32, count: u32) -> *mut u8 {
    if vt == VT_RECORD {
        return std::ptr::null_mut();
    }
    let mut bound = [0u8; 8];
    bound[0..4].copy_from_slice(&count.to_le_bytes());
    bound[4..8].copy_from_slice(&lbound.to_le_bytes());
    let psa = safearray_create_internal(vt, 1, bound.as_ptr(), 0);
    if !psa.is_null() {
        let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
        std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_CREATEVECTOR);
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCreateVectorEx`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCreateVectorEx(
    vt: u16,
    lbound: i32,
    count: u32,
    pv_extra: *mut c_void,
) -> *mut u8 {
    let mut bound = [0u8; 8];
    bound[0..4].copy_from_slice(&count.to_le_bytes());
    bound[4..8].copy_from_slice(&lbound.to_le_bytes());
    let psa = SafeArrayCreateEx(vt, 1, bound.as_ptr(), pv_extra);
    if !psa.is_null() {
        let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
        std::ptr::write_unaligned(psa.add(2) as *mut u16, features | FADF_CREATEVECTOR);
    }
    psa
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayDestroy`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayDestroy(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = SafeArrayDestroyData(psa);
    if hr != crate::types::S_OK {
        return hr;
    }
    SafeArrayDestroyDescriptor(psa)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayRedim`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayRedim(psa: *mut u8, psabound: *const u8) -> i32 {
    if psa.is_null() || psabound.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    if dims == 0 {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if (features & FADF_FIXEDSIZE) != 0 || locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let hr = SafeArrayLock(psa);
    if hr != crate::types::S_OK {
        return hr;
    }
    let new_cnt = std::ptr::read_unaligned(psabound as *const u32);
    let new_lb = std::ptr::read_unaligned(psabound.add(4) as *const i32);
    let old_cnt = std::ptr::read_unaligned(psa.add(24) as *const u32);
    // `rgsabound[0]` is always the rightmost (last) dimension.
    std::ptr::write_unaligned(psa.add(28) as *mut i32, new_lb);

    if new_cnt != old_cnt {
        // Compute product of all other dimensions (`1..dims`).
        let mut inner_stride: usize = 1;
        for i in 1..dims {
            let c = std::ptr::read_unaligned(psa.add(24 + i * 8) as *const u32) as usize;
            inner_stride = inner_stride.saturating_mul(c);
        }
        let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
        let old_total = inner_stride.saturating_mul(old_cnt as usize);
        let new_total = match inner_stride.checked_mul(new_cnt as usize) {
            Some(t) => t,
            None => {
                let _ = SafeArrayUnlock(psa);
                return E_OUTOFMEMORY;
            }
        };

        if new_cnt < old_cnt {
            let _ = safearray_destroy_cells(psa, new_total);
            if new_total == 0 {
                let old_data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
                if !old_data.is_null() && crate::heap::is_ours(old_data) {
                    crate::heap::free(old_data);
                }
                std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, std::ptr::null_mut());
            }
        } else {
            let Some(new_bytes) = new_total.checked_mul(elem_sz) else {
                let _ = SafeArrayUnlock(psa);
                return E_OUTOFMEMORY;
            };
            let new_data = if new_bytes > 0 {
                let p = crate::heap::alloc(new_bytes, true) as *mut u8;
                if p.is_null() {
                    let _ = SafeArrayUnlock(psa);
                    return E_OUTOFMEMORY;
                }
                let old_data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
                let old_bytes = old_total.saturating_mul(elem_sz);
                if !old_data.is_null() && old_bytes > 0 {
                    std::ptr::copy_nonoverlapping(old_data, p, old_bytes);
                }
                if !old_data.is_null() && crate::heap::is_ours(old_data as *mut c_void) {
                    crate::heap::free(old_data as *mut c_void);
                }
                p as *mut c_void
            } else {
                std::ptr::null_mut()
            };
            std::ptr::write_unaligned(psa.add(16) as *mut *mut c_void, new_data);
            let cur_feat = std::ptr::read_unaligned(psa.add(2) as *const u16);
            std::ptr::write_unaligned(psa.add(2) as *mut u16, cur_feat & !FADF_DATADELETED);
        }
        std::ptr::write_unaligned(psa.add(24) as *mut u32, new_cnt);
    }

    let _ = SafeArrayUnlock(psa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetVartype`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetVartype(psa: *const u8, pvt: *mut u16) -> i32 {
    if psa.is_null() || pvt.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) != 0 {
        std::ptr::write_unaligned(pvt, VT_RECORD);
    } else if (features & (FADF_HAVEIID | FADF_DISPATCH)) == (FADF_HAVEIID | FADF_DISPATCH) {
        std::ptr::write_unaligned(pvt, VT_DISPATCH);
    } else if (features & FADF_HAVEIID) != 0 {
        std::ptr::write_unaligned(pvt, VT_UNKNOWN);
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        std::ptr::write_unaligned(pvt, safearray_get_hidden_u32(psa) as u16);
    } else {
        return crate::types::E_INVALIDARG;
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArraySetIID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArraySetIID(psa: *mut u8, guid: *const u8) -> i32 {
    if psa.is_null() || guid.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_HAVEIID) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let mut bytes = [0u8; 16];
    std::ptr::copy_nonoverlapping(guid, bytes.as_mut_ptr(), 16);
    safearray_set_hidden_guid(psa, &bytes);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetIID`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetIID(psa: *const u8, pguid: *mut u8) -> i32 {
    if psa.is_null() || pguid.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_HAVEIID) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let bytes = safearray_get_hidden_guid(psa);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pguid, 16);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArraySetRecordInfo`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArraySetRecordInfo(
    psa: *mut u8,
    rec_info: *mut c_void,
) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let old = safearray_get_hidden_rec_info(psa);
    if !rec_info.is_null() {
        crate::com::com_call_add_ref(rec_info);
    }
    safearray_set_hidden_rec_info(psa, rec_info);
    if !old.is_null() {
        crate::com::com_call_release(old);
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayGetRecordInfo`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayGetRecordInfo(
    psa: *const u8,
    prec_info: *mut *mut c_void,
) -> i32 {
    if psa.is_null() || prec_info.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(prec_info, std::ptr::null_mut());
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    if (features & FADF_RECORD) == 0 {
        return crate::types::E_INVALIDARG;
    }
    let cur = safearray_get_hidden_rec_info(psa);
    if !cur.is_null() {
        crate::com::com_call_add_ref(cur);
    }
    std::ptr::write_unaligned(prec_info, cur);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetElemsize(psa: *const u8) -> u32 {
    if psa.is_null() {
        0
    } else {
        std::ptr::read_unaligned(psa.add(4) as *const u32)
    }
}

pub unsafe extern "win64" fn SafeArrayGetLBound(psa: *const u8, dim: u32, out: *mut i32) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    if dim == 0 || dim > dims {
        return DISP_E_BADINDEX;
    }
    let idx = (dims - dim) as usize;
    let lb = std::ptr::read_unaligned(psa.add(24 + idx * 8 + 4) as *const i32);
    std::ptr::write_unaligned(out, lb);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetUBound(psa: *const u8, dim: u32, out: *mut i32) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    if dim == 0 || dim > dims {
        return DISP_E_BADINDEX;
    }
    let idx = (dims - dim) as usize;
    let cnt = std::ptr::read_unaligned(psa.add(24 + idx * 8) as *const u32) as i32;
    let lb = std::ptr::read_unaligned(psa.add(24 + idx * 8 + 4) as *const i32);
    std::ptr::write_unaligned(out, lb.wrapping_add(cnt).wrapping_sub(1));
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayLock(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    std::ptr::write_unaligned(psa.add(8) as *mut u32, locks.saturating_add(1));
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayUnlock(psa: *mut u8) -> i32 {
    if psa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let locks = std::ptr::read_unaligned(psa.add(8) as *const u32);
    if locks == 0 {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(psa.add(8) as *mut u32, locks - 1);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayAccessData(psa: *mut u8, out: *mut *mut c_void) -> i32 {
    if psa.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut c_void);
    std::ptr::write_unaligned(out, data);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayUnaccessData(psa: *mut u8) -> i32 {
    SafeArrayUnlock(psa)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayPtrOfIndex`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayPtrOfIndex(
    psa: *mut u8,
    indices: *const i32,
    out: *mut *mut c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as usize;
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32) as usize;
    let data = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
    if dims == 0 || data.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let mut flat: usize = 0;
    let mut stride: usize = 1;
    for d in 0..dims {
        let b_idx = dims - 1 - d;
        let cnt = std::ptr::read_unaligned(psa.add(24 + b_idx * 8) as *const u32) as i64;
        let lb = std::ptr::read_unaligned(psa.add(24 + b_idx * 8 + 4) as *const i32) as i64;
        let idx = std::ptr::read_unaligned(indices.add(d)) as i64;
        let off = idx - lb;
        if off < 0 || off >= cnt {
            return DISP_E_BADINDEX;
        }
        flat = flat.saturating_add((off as usize).saturating_mul(stride));
        stride = stride.saturating_mul(cnt as usize);
    }
    std::ptr::write_unaligned(out, data.add(flat.saturating_mul(elem_sz)) as *mut c_void);
    crate::types::S_OK
}

pub unsafe extern "win64" fn SafeArrayGetElement(
    psa: *mut u8,
    indices: *const i32,
    out: *mut c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() || out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let hr = SafeArrayPtrOfIndex(psa, indices, &mut ptr);
    if hr != crate::types::S_OK {
        let _ = SafeArrayUnlock(psa);
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let sz = SafeArrayGetElemsize(psa) as usize;
    let res = if (features & FADF_BSTR) != 0 && sz == std::mem::size_of::<*mut u16>() {
        let src_bstr = std::ptr::read_unaligned(ptr as *const *const u16);
        match copy_bstr(src_bstr) {
            Ok(dup) => {
                std::ptr::write_unaligned(out as *mut *mut u16, dup);
                crate::types::S_OK
            }
            Err(e) => e,
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && sz == std::mem::size_of::<*mut c_void>()
    {
        let obj = std::ptr::read_unaligned(ptr as *const *mut c_void);
        if !obj.is_null() {
            crate::com::com_call_add_ref(obj);
        }
        std::ptr::write_unaligned(out as *mut *mut c_void, obj);
        crate::types::S_OK
    } else if (features & FADF_VARIANT) != 0 && sz == 24 {
        let mut tmp = [0u8; 24];
        let copy_hr = variant_copy_into_buf(&mut tmp, ptr as *const u8);
        if copy_hr != crate::types::S_OK {
            copy_hr
        } else {
            std::ptr::copy_nonoverlapping(tmp.as_ptr(), out as *mut u8, 24);
            crate::types::S_OK
        }
    } else if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            crate::com::com_call_slot(
                rec_info,
                IRECORDINFO_RECORD_COPY,
                ptr as u64,
                out as u64,
                0,
            )
        } else {
            std::ptr::copy_nonoverlapping(ptr as *const u8, out as *mut u8, sz);
            crate::types::S_OK
        }
    } else {
        std::ptr::copy_nonoverlapping(ptr as *const u8, out as *mut u8, sz);
        crate::types::S_OK
    };
    let _ = SafeArrayUnlock(psa);
    res
}

pub unsafe extern "win64" fn SafeArrayPutElement(
    psa: *mut u8,
    indices: *const i32,
    val: *const c_void,
) -> i32 {
    if psa.is_null() || indices.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let _ = SafeArrayLock(psa);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let hr = SafeArrayPtrOfIndex(psa, indices, &mut ptr);
    if hr != crate::types::S_OK {
        let _ = SafeArrayUnlock(psa);
        return hr;
    }
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let sz = SafeArrayGetElemsize(psa) as usize;
    // Per Windows SafeArrayPutElement ABI, `val` is the BSTR or COM interface pointer itself
    // (and may be NULL) for VT_BSTR / VT_UNKNOWN / VT_DISPATCH, and a pointer to the value
    // for all other types (including VT_VARIANT, VT_RECORD, and scalars).
    let res = if (features & FADF_BSTR) != 0 && sz == std::mem::size_of::<*mut u16>() {
        match copy_bstr(val as *const u16) {
            Ok(dup) => {
                let old = std::ptr::read_unaligned(ptr as *const *mut u16);
                std::ptr::write_unaligned(ptr as *mut *mut u16, dup);
                if !old.is_null() {
                    SysFreeString(old);
                }
                crate::types::S_OK
            }
            Err(e) => e,
        }
    } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
        && sz == std::mem::size_of::<*mut c_void>()
    {
        let new_obj = val as *mut c_void;
        if !new_obj.is_null() {
            crate::com::com_call_add_ref(new_obj);
        }
        let old = std::ptr::read_unaligned(ptr as *const *mut c_void);
        std::ptr::write_unaligned(ptr as *mut *mut c_void, new_obj);
        if !old.is_null() {
            crate::com::com_call_release(old);
        }
        crate::types::S_OK
    } else if (features & FADF_VARIANT) != 0 && sz == 24 {
        if val.is_null() {
            crate::types::E_INVALIDARG
        } else {
            VariantCopy(ptr as *mut u8, val as *const u8)
        }
    } else if (features & FADF_RECORD) != 0 {
        if val.is_null() {
            crate::types::E_INVALIDARG
        } else {
            let rec_info = safearray_get_hidden_rec_info(psa);
            if !rec_info.is_null() {
                crate::com::com_call_slot(
                    rec_info,
                    IRECORDINFO_RECORD_COPY,
                    val as u64,
                    ptr as u64,
                    0,
                )
            } else {
                std::ptr::copy_nonoverlapping(val as *const u8, ptr as *mut u8, sz);
                crate::types::S_OK
            }
        }
    } else if val.is_null() {
        crate::types::E_INVALIDARG
    } else {
        std::ptr::copy_nonoverlapping(val as *const u8, ptr as *mut u8, sz);
        crate::types::S_OK
    };
    let _ = SafeArrayUnlock(psa);
    res
}

unsafe fn safearray_copy_data_inner(src: *const u8, dst: *mut u8) -> i32 {
    let features = std::ptr::read_unaligned(src.add(2) as *const u16);
    let elem_sz = std::ptr::read_unaligned(src.add(4) as *const u32) as usize;
    let total = safearray_total_elems(src).unwrap_or(0);
    let src_data = std::ptr::read_unaligned(src.add(16) as *const *const u8);
    let dst_data = std::ptr::read_unaligned(dst.add(16) as *const *mut u8);

    if total > 0 && !src_data.is_null() && !dst_data.is_null() {
        if (features & FADF_BSTR) != 0 && elem_sz == std::mem::size_of::<*mut u16>() {
            for i in 0..total {
                let s = std::ptr::read_unaligned(src_data.add(i * elem_sz) as *const *const u16);
                let cloned = match copy_bstr(s) {
                    Ok(c) => c,
                    Err(hr) => return hr,
                };
                let slot = dst_data.add(i * elem_sz) as *mut *mut u16;
                let old = std::ptr::read_unaligned(slot);
                std::ptr::write_unaligned(slot, cloned);
                if !old.is_null() {
                    SysFreeString(old);
                }
            }
        } else if (features & (FADF_UNKNOWN | FADF_DISPATCH)) != 0
            && elem_sz == std::mem::size_of::<*mut c_void>()
        {
            for i in 0..total {
                let obj = std::ptr::read_unaligned(src_data.add(i * elem_sz) as *const *mut c_void);
                if !obj.is_null() {
                    crate::com::com_call_add_ref(obj);
                }
                let slot = dst_data.add(i * elem_sz) as *mut *mut c_void;
                let old = std::ptr::read_unaligned(slot);
                std::ptr::write_unaligned(slot, obj);
                if !old.is_null() {
                    crate::com::com_call_release(old);
                }
            }
        } else if (features & FADF_VARIANT) != 0 && elem_sz == 24 {
            for i in 0..total {
                let hr = VariantCopy(dst_data.add(i * 24), src_data.add(i * 24));
                if hr != crate::types::S_OK {
                    return hr;
                }
            }
        } else if (features & FADF_RECORD) != 0 {
            let rec_info = safearray_get_hidden_rec_info(src);
            if !rec_info.is_null() {
                for i in 0..total {
                    let hr = crate::com::com_call_slot(
                        rec_info,
                        IRECORDINFO_RECORD_COPY,
                        src_data.add(i * elem_sz) as u64,
                        dst_data.add(i * elem_sz) as u64,
                        0,
                    );
                    if hr < 0 {
                        return hr;
                    }
                }
                let _ = SafeArraySetRecordInfo(dst, rec_info);
            } else {
                std::ptr::copy_nonoverlapping(src_data, dst_data, total.saturating_mul(elem_sz));
            }
        } else {
            std::ptr::copy_nonoverlapping(src_data, dst_data, total.saturating_mul(elem_sz));
        }
    }

    if (features & FADF_HAVEIID) != 0 {
        let g = safearray_get_hidden_guid(src);
        let dst_feat = std::ptr::read_unaligned(dst.add(2) as *const u16);
        if (dst_feat & FADF_HAVEIID) != 0 {
            safearray_set_hidden_guid(dst, &g);
        }
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        let dst_feat = std::ptr::read_unaligned(dst.add(2) as *const u16);
        if (dst_feat & FADF_HAVEVARTYPE) != 0 {
            safearray_set_hidden_u32(dst, safearray_get_hidden_u32(src));
        }
    }
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCopyData`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCopyData(psa_src: *const u8, psa_dst: *mut u8) -> i32 {
    if psa_src.is_null() || psa_dst.is_null() {
        return crate::types::E_INVALIDARG;
    }
    let dims_src = std::ptr::read_unaligned(psa_src as *const u16);
    let dims_dst = std::ptr::read_unaligned(psa_dst as *const u16);
    let sz_src = std::ptr::read_unaligned(psa_src.add(4) as *const u32);
    let sz_dst = std::ptr::read_unaligned(psa_dst.add(4) as *const u32);
    if dims_src != dims_dst || sz_src != sz_dst {
        return crate::types::E_INVALIDARG;
    }
    for d in 0..dims_src as usize {
        let c1 = std::ptr::read_unaligned(psa_src.add(24 + d * 8) as *const u32);
        let c2 = std::ptr::read_unaligned(psa_dst.add(24 + d * 8) as *const u32);
        if c1 != c2 {
            return crate::types::E_INVALIDARG;
        }
    }
    safearray_copy_data_inner(psa_src, psa_dst)
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`SafeArrayCopy`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn SafeArrayCopy(psa: *const u8, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    if psa.is_null() {
        return crate::types::S_OK;
    }
    let dims = std::ptr::read_unaligned(psa as *const u16) as u32;
    let features = std::ptr::read_unaligned(psa.add(2) as *const u16);
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32);
    let mut dup: *mut u8 = std::ptr::null_mut();
    let hr = SafeArrayAllocDescriptor(dims, &mut dup);
    if hr != crate::types::S_OK || dup.is_null() {
        return hr;
    }
    std::ptr::write_unaligned(dup.add(2) as *mut u16, features & !IGNORED_COPY_FEATURES);
    std::ptr::write_unaligned(dup.add(4) as *mut u32, elem_sz);
    std::ptr::copy_nonoverlapping(psa.add(24), dup.add(24), (dims as usize) * 8);

    if (features & FADF_RECORD) != 0 {
        let rec_info = safearray_get_hidden_rec_info(psa);
        if !rec_info.is_null() {
            let _ = SafeArraySetRecordInfo(dup, rec_info);
        }
    } else if (features & FADF_HAVEIID) != 0 {
        safearray_set_hidden_guid(dup, &safearray_get_hidden_guid(psa));
    } else if (features & FADF_HAVEVARTYPE) != 0 {
        safearray_set_hidden_u32(dup, safearray_get_hidden_u32(psa));
    }

    let hr_alloc = SafeArrayAllocData(dup);
    if hr_alloc != crate::types::S_OK {
        let _ = SafeArrayDestroyDescriptor(dup);
        return hr_alloc;
    }
    let hr_copy = safearray_copy_data_inner(psa, dup);
    if hr_copy != crate::types::S_OK {
        let _ = SafeArrayDestroy(dup);
        return hr_copy;
    }
    std::ptr::write_unaligned(out, dup);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`VectorFromBstr`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn VectorFromBstr(bstr: *const u16, ppsa: *mut *mut u8) -> i32 {
    if ppsa.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(ppsa, std::ptr::null_mut());
    let byte_len = SysStringByteLen(bstr as *mut u16);
    let psa = SafeArrayCreateVector(VT_UI1, 0, byte_len);
    if psa.is_null() {
        return E_OUTOFMEMORY;
    }
    if byte_len > 0 && !bstr.is_null() {
        let dst = std::ptr::read_unaligned(psa.add(16) as *const *mut u8);
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(bstr as *const u8, dst, byte_len as usize);
        }
    }
    std::ptr::write_unaligned(ppsa, psa);
    crate::types::S_OK
}

/// Based on Wine 11.23 `dlls/oleaut32/safearray.c` (`BstrFromVector`, LGPL-2.1-or-later).
pub unsafe extern "win64" fn BstrFromVector(psa: *const u8, pbstr: *mut *mut u16) -> i32 {
    if psa.is_null() || pbstr.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbstr, std::ptr::null_mut());
    let dims = std::ptr::read_unaligned(psa as *const u16);
    let elem_sz = std::ptr::read_unaligned(psa.add(4) as *const u32);
    if dims != 1 || elem_sz != 1 {
        return crate::types::E_INVALIDARG;
    }
    let cnt = std::ptr::read_unaligned(psa.add(24) as *const u32);
    let data = std::ptr::read_unaligned(psa.add(16) as *const *const u8);
    let bstr = SysAllocStringByteLen(if cnt > 0 { data } else { std::ptr::null() }, cnt);
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(pbstr, bstr);
    crate::types::S_OK
}

const OLE_EPOCH_CIVIL_DAYS: i64 = -25_569; // 1899-12-30 relative to 1970-01-01
const OLE_MIN_DAY: i64 = -657_434; // 0100-01-01
const OLE_MAX_DAY: i64 = 2_958_465; // 9999-12-31

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Proleptic Gregorian civil date -> days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Days since 1970-01-01 -> proleptic Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

pub unsafe extern "win64" fn SystemTimeToVariantTime(st: *const u16, out: *mut f64) -> i32 {
    if st.is_null() || out.is_null() {
        return 0;
    }
    let raw_year = std::ptr::read_unaligned(st.add(0)) as i64;
    let month = std::ptr::read_unaligned(st.add(1)) as u32;
    let day = std::ptr::read_unaligned(st.add(3)) as u32;
    let hour = std::ptr::read_unaligned(st.add(4)) as u32;
    let minute = std::ptr::read_unaligned(st.add(5)) as u32;
    let second = std::ptr::read_unaligned(st.add(6)) as u32;

    if raw_year > 9999 || !(1..=12).contains(&month) || hour >= 24 || minute >= 60 || second >= 60 {
        return 0;
    }
    // Windows 10 1903+ Y2K two-digit year window: 0..=49 -> 2000..=2049, 50..=99 -> 1950..=1999.
    let year = if raw_year <= 49 {
        2000 + raw_year
    } else if raw_year < 100 {
        1900 + raw_year
    } else {
        raw_year
    };
    let max_day = days_in_month(year, month);
    if day > max_day {
        return 0;
    }
    // Day == 0 rolls back one calendar day from the 1st of the month.
    let civil_days = if day == 0 {
        days_from_civil(year, month, 1) - 1
    } else {
        days_from_civil(year, month, day)
    };
    let day_offset = civil_days - OLE_EPOCH_CIVIL_DAYS;
    if !(OLE_MIN_DAY..=OLE_MAX_DAY).contains(&day_offset) {
        return 0;
    }
    let frac = (hour * 3600 + minute * 60 + second) as f64 / 86_400.0;
    let vt = if day_offset >= 0 {
        day_offset as f64 + frac
    } else {
        day_offset as f64 - frac
    };
    std::ptr::write_unaligned(out, vt);
    1
}

crate::win64_bridge!(fn variant_time_to_system_time_impl(f64, *mut u16) -> i32);

/// Bridged via `EXTRA_EXPORTS` + `win64_bridge!` so ARM64 reads `vt` from Win64 XMM0
/// and `st` from Win64 RDX.
unsafe extern "win64" fn variant_time_to_system_time_impl(vt: f64, st: *mut u16) -> i32 {
    if st.is_null() || !vt.is_finite() {
        return 0;
    }
    let mut day_offset = vt.trunc() as i64;
    if !(OLE_MIN_DAY..=OLE_MAX_DAY).contains(&day_offset) {
        return 0;
    }
    let frac = (vt - vt.trunc()).abs();
    // Round at millisecond precision so IEEE-754 noise does not under-count exact seconds
    // while sub-second fractions like .999999 stay on 23:59:59.
    let total_ms = (frac * 86_400_000.0 + 0.5).floor() as i64;
    let mut total_secs = total_ms / 1000;
    if total_secs >= 86_400 {
        total_secs -= 86_400;
        day_offset += 1;
        if day_offset > OLE_MAX_DAY {
            return 0;
        }
    }
    let civil_days = day_offset + OLE_EPOCH_CIVIL_DAYS;
    let (year, month, day) = civil_from_days(civil_days);
    let dow = (civil_days + 4).rem_euclid(7) as u16;
    let hour = (total_secs / 3600) as u16;
    let minute = ((total_secs % 3600) / 60) as u16;
    let second = (total_secs % 60) as u16;

    std::ptr::write_unaligned(st.add(0), year as u16);
    std::ptr::write_unaligned(st.add(1), month as u16);
    std::ptr::write_unaligned(st.add(2), dow);
    std::ptr::write_unaligned(st.add(3), day as u16);
    std::ptr::write_unaligned(st.add(4), hour);
    std::ptr::write_unaligned(st.add(5), minute);
    std::ptr::write_unaligned(st.add(6), second);
    std::ptr::write_unaligned(st.add(7), 0u16);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_clear_frees_safearray_and_change_type_coerces() {
        unsafe {
            // 1. VariantClear frees VT_ARRAY | VT_I4 without leaking or hitting a stub.
            let mut bounds = [0u8; 8];
            (bounds.as_mut_ptr() as *mut u32).write_unaligned(4); // cElements = 4
            (bounds.as_mut_ptr().add(4) as *mut i32).write_unaligned(0); // lLbound = 0
            let psa = SafeArrayCreate(VT_I4, 1, bounds.as_ptr());
            assert!(!psa.is_null());
            let mut var = [0u8; 24];
            VariantInit(var.as_mut_ptr());
            (var.as_mut_ptr() as *mut u16).write_unaligned(0x2000 | VT_I4);
            (var.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa);
            assert_eq!(VariantClear(var.as_mut_ptr()), crate::types::S_OK);
            assert_eq!((var.as_ptr() as *const u16).read_unaligned(), VT_EMPTY);

            // 2. VariantChangeType: I4 -> BSTR -> R8 -> BOOL -> I2 (including in-place)
            let mut v_i4 = [0u8; 24];
            VariantInit(v_i4.as_mut_ptr());
            (v_i4.as_mut_ptr() as *mut u16).write_unaligned(VT_I4);
            (v_i4.as_mut_ptr().add(8) as *mut i32).write_unaligned(-42);

            let mut v_str = [0u8; 24];
            VariantInit(v_str.as_mut_ptr());
            assert_eq!(VariantChangeType(v_str.as_mut_ptr(), v_i4.as_ptr(), 0, VT_BSTR), crate::types::S_OK);
            assert_eq!((v_str.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
            let bstr = (v_str.as_ptr().add(8) as *const *const u16).read_unaligned();
            assert_eq!(crate::strings::from_wide(bstr), "-42");

            // In-place BSTR -> R8
            assert_eq!(VariantChangeType(v_str.as_mut_ptr(), v_str.as_ptr(), 0, VT_R8), crate::types::S_OK);
            assert_eq!((v_str.as_ptr() as *const u16).read_unaligned(), VT_R8);
            assert_eq!((v_str.as_ptr().add(8) as *const f64).read_unaligned(), -42.0);

            // R8 -> BOOL (-1 = VARIANT_TRUE)
            let mut v_bool = [0u8; 24];
            VariantInit(v_bool.as_mut_ptr());
            assert_eq!(VariantChangeType(v_bool.as_mut_ptr(), v_str.as_ptr(), 0, VT_BOOL), crate::types::S_OK);
            assert_eq!((v_bool.as_ptr().add(8) as *const i16).read_unaligned(), -1);

            // Overflow check: -42 -> VT_UI4 returns DISP_E_OVERFLOW
            let mut v_u4 = [0u8; 24];
            VariantInit(v_u4.as_mut_ptr());
            assert_eq!(VariantChangeType(v_u4.as_mut_ptr(), v_i4.as_ptr(), 0, VT_UI4), DISP_E_OVERFLOW);

            // Halfway float rounding follows OLE Automation ties-to-even semantics.
            for (input, expected_i4) in [(0.5f64, 0i32), (-0.5, 0), (1.5, 2), (2.5, 2), (-2.5, -2)] {
                let mut vr = [0u8; 24];
                let mut vi = [0u8; 24];
                VariantInit(vr.as_mut_ptr());
                VariantInit(vi.as_mut_ptr());
                (vr.as_mut_ptr() as *mut u16).write_unaligned(VT_R8);
                (vr.as_mut_ptr().add(8) as *mut f64).write_unaligned(input);
                assert_eq!(VariantChangeType(vi.as_mut_ptr(), vr.as_ptr(), 0, VT_I4), crate::types::S_OK);
                assert_eq!((vi.as_ptr().add(8) as *const i32).read_unaligned(), expected_i4);
            }
            for (input, expected_u4) in [(0.5f64, 0u32), (1.5, 2), (2.5, 2)] {
                let mut vr = [0u8; 24];
                let mut vu = [0u8; 24];
                VariantInit(vr.as_mut_ptr());
                VariantInit(vu.as_mut_ptr());
                (vr.as_mut_ptr() as *mut u16).write_unaligned(VT_R8);
                (vr.as_mut_ptr().add(8) as *mut f64).write_unaligned(input);
                assert_eq!(VariantChangeType(vu.as_mut_ptr(), vr.as_ptr(), 0, VT_UI4), crate::types::S_OK);
                assert_eq!((vu.as_ptr().add(8) as *const u32).read_unaligned(), expected_u4);
            }
        }
    }

    #[test]
    fn variant_copy_copyind_and_clear_all_kinds_both_orders_no_double_free() {
        use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

        #[repr(C)]
        struct MockComObj {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        unsafe extern "win64" fn mock_qi(
            _this: *mut MockComObj,
            _riid: *const c_void,
            _ppv: *mut *mut c_void,
        ) -> i32 {
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn mock_add_ref(this: *mut MockComObj) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut MockComObj) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double Release detected on MockComObj");
            prev - 1
        }
        let com_vtbl: [usize; 3] = [
            mock_qi as *const () as usize,
            mock_add_ref as *const () as usize,
            mock_release as *const () as usize,
        ];

        // Mock IRecordInfo (19 vtable slots: 0..2 IUnknown, 5 RecordCopy, 16 RecordCreate, 18 RecordDestroy).
        #[repr(C)]
        struct MockRecInfo {
            vtbl: *const usize,
            refs: AtomicU32,
            live_records: AtomicI32,
        }
        unsafe extern "win64" fn ri_add_ref(this: *mut MockRecInfo) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn ri_release(this: *mut MockRecInfo) -> u32 {
            let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double Release on MockRecInfo");
            prev - 1
        }
        unsafe extern "win64" fn ri_record_copy(
            _this: *mut MockRecInfo,
            src: *const u64,
            dst: *mut u64,
        ) -> i32 {
            if src.is_null() || dst.is_null() {
                return crate::types::E_INVALIDARG;
            }
            std::ptr::write_unaligned(dst, std::ptr::read_unaligned(src));
            crate::types::S_OK
        }
        unsafe extern "win64" fn ri_record_create(this: *mut MockRecInfo) -> *mut c_void {
            (*this).live_records.fetch_add(1, Ordering::AcqRel);
            crate::heap::alloc(8, true)
        }
        unsafe extern "win64" fn ri_record_destroy(
            this: *mut MockRecInfo,
            rec: *mut c_void,
        ) -> i32 {
            let prev = (*this).live_records.fetch_sub(1, Ordering::AcqRel);
            assert!(prev > 0, "double RecordDestroy detected");
            crate::heap::free(rec);
            crate::types::S_OK
        }
        let mut ri_vtbl = [0usize; 19];
        ri_vtbl[0] = mock_qi as *const () as usize;
        ri_vtbl[1] = ri_add_ref as *const () as usize;
        ri_vtbl[2] = ri_release as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_COPY] = ri_record_copy as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_CREATE] = ri_record_create as *const () as usize;
        ri_vtbl[IRECORDINFO_RECORD_DESTROY] = ri_record_destroy as *const () as usize;

        for clear_src_first in [true, false] {
            unsafe {
                // 1. VT_BSTR: deep copy & clear in both orders
                let w_hello = crate::strings::to_wide_z("HelloVariant");
                let mut src = [0u8; 24];
                let mut dst = [0u8; 24];
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (src.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(w_hello.as_ptr()));
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let src_p = (src.as_ptr().add(8) as *const *mut u16).read_unaligned();
                let dst_p = (dst.as_ptr().add(8) as *const *mut u16).read_unaligned();
                assert_ne!(src_p, dst_p);
                // Self-copy is a safe no-op.
                assert_eq!(VariantCopy(dst.as_mut_ptr(), dst.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr().add(8) as *const *mut u16).read_unaligned(), dst_p);

                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(dst_p), "HelloVariant");
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(src_p), "HelloVariant");
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 2. VT_ARRAY | VT_I4: deep copy via SafeArrayCopy & clear in both orders
                let psa = SafeArrayCreateVector(VT_I4, 0, 3);
                assert!(!psa.is_null());
                for (i, val) in [10i32, 20, 30].iter().enumerate() {
                    let idx = i as i32;
                    assert_eq!(
                        SafeArrayPutElement(psa, &idx, val as *const i32 as *const c_void),
                        crate::types::S_OK
                    );
                }
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_I4);
                (src.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let psa_dst = (dst.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(psa, psa_dst);

                let check_i4_sa = |arr: *mut u8| {
                    for (i, expected) in [10i32, 20, 30].iter().enumerate() {
                        let idx = i as i32;
                        let mut got = 0i32;
                        assert_eq!(
                            SafeArrayGetElement(arr, &idx, &mut got as *mut i32 as *mut c_void),
                            crate::types::S_OK
                        );
                        assert_eq!(got, *expected);
                    }
                };
                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    check_i4_sa(psa_dst);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    check_i4_sa(psa);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 3. VT_ARRAY | VT_BSTR: deep-copies both SAFEARRAY and each BSTR element
                let psa_bstr = SafeArrayCreateVector(VT_BSTR, 0, 2);
                let mut raw_data: *mut c_void = std::ptr::null_mut();
                assert_eq!(SafeArrayAccessData(psa_bstr, &mut raw_data), crate::types::S_OK);
                let b0 = SysAllocString(crate::strings::to_wide_z("alpha").as_ptr());
                let b1 = SysAllocString(crate::strings::to_wide_z("beta").as_ptr());
                (raw_data as *mut *mut u16).write_unaligned(b0);
                (raw_data as *mut *mut u16).add(1).write_unaligned(b1);
                assert_eq!(SafeArrayUnaccessData(psa_bstr), crate::types::S_OK);

                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_BSTR);
                (src.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(psa_bstr);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let psa_bstr_dst = (dst.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(psa_bstr, psa_bstr_dst);

                let check_bstr_sa = |arr: *mut u8| {
                    let mut p: *mut c_void = std::ptr::null_mut();
                    assert_eq!(SafeArrayAccessData(arr, &mut p), crate::types::S_OK);
                    let s0 = (p as *const *const u16).read_unaligned();
                    let s1 = (p as *const *const u16).add(1).read_unaligned();
                    assert_eq!(crate::strings::from_wide(s0), "alpha");
                    assert_eq!(crate::strings::from_wide(s1), "beta");
                    assert_eq!(SafeArrayUnaccessData(arr), crate::types::S_OK);
                };
                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    check_bstr_sa(psa_bstr_dst);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    check_bstr_sa(psa_bstr);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }

                // 4. VT_UNKNOWN and VT_DISPATCH: AddRef on copy, Release on clear in both orders
                for vt_com in [VT_UNKNOWN, VT_DISPATCH] {
                    let mut obj = MockComObj {
                        vtbl: com_vtbl.as_ptr(),
                        refs: AtomicU32::new(1),
                    };
                    let obj_ptr = &mut obj as *mut MockComObj as *mut c_void;
                    VariantInit(src.as_mut_ptr());
                    VariantInit(dst.as_mut_ptr());
                    (src.as_mut_ptr() as *mut u16).write_unaligned(vt_com);
                    (src.as_mut_ptr().add(8) as *mut *mut c_void).write_unaligned(obj_ptr);

                    assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                    assert_eq!(obj.refs.load(Ordering::Acquire), 2);
                    if clear_src_first {
                        assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                        assert_eq!(obj.refs.load(Ordering::Acquire), 1);
                        assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    } else {
                        assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                        assert_eq!(obj.refs.load(Ordering::Acquire), 1);
                        assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    }
                    assert_eq!(obj.refs.load(Ordering::Acquire), 0);
                }

                // 5. VT_BYREF (scalar, BSTR, SAFEARRAY, IUnknown, VT_VARIANT):
                //    VariantCopy copies pointer without taking ownership;
                //    VariantCopyInd dereferences into an owned copy.
                let mut i4_target = 777i32;
                let mut byref_i4 = [0u8; 24];
                VariantInit(byref_i4.as_mut_ptr());
                (byref_i4.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_I4);
                (byref_i4.as_mut_ptr().add(8) as *mut *mut i32).write_unaligned(&mut i4_target);

                let mut byref_copy = [0u8; 24];
                VariantInit(byref_copy.as_mut_ptr());
                assert_eq!(VariantCopy(byref_copy.as_mut_ptr(), byref_i4.as_ptr()), crate::types::S_OK);
                assert_eq!((byref_copy.as_ptr() as *const u16).read_unaligned(), VT_BYREF | VT_I4);
                assert_eq!(
                    (byref_copy.as_ptr().add(8) as *const *mut i32).read_unaligned(),
                    &mut i4_target as *mut i32
                );

                // VariantCopyInd resolves VT_BYREF|VT_I4 -> owned VT_I4 (also in-place!).
                let mut ind_out = [0u8; 24];
                VariantInit(ind_out.as_mut_ptr());
                assert_eq!(VariantCopyInd(ind_out.as_mut_ptr(), byref_i4.as_ptr()), crate::types::S_OK);
                assert_eq!((ind_out.as_ptr() as *const u16).read_unaligned(), VT_I4);
                assert_eq!((ind_out.as_ptr().add(8) as *const i32).read_unaligned(), 777);
                assert_eq!(VariantCopyInd(byref_copy.as_mut_ptr(), byref_copy.as_ptr()), crate::types::S_OK);
                assert_eq!((byref_copy.as_ptr() as *const u16).read_unaligned(), VT_I4);
                assert_eq!((byref_copy.as_ptr().add(8) as *const i32).read_unaligned(), 777);
                assert_eq!(VariantClear(byref_i4.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(byref_copy.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);

                // VT_BYREF | VT_ARRAY | VT_I4: VariantCopy does not free; VariantCopyInd deep-copies.
                let mut sa_owner = SafeArrayCreateVector(VT_I4, 0, 1);
                let idx0 = 0i32;
                let v99 = 99i32;
                assert_eq!(SafeArrayPutElement(sa_owner, &idx0, &v99 as *const i32 as *const c_void), crate::types::S_OK);
                let mut byref_sa = [0u8; 24];
                VariantInit(byref_sa.as_mut_ptr());
                (byref_sa.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_ARRAY | VT_I4);
                (byref_sa.as_mut_ptr().add(8) as *mut *mut *mut u8).write_unaligned(&mut sa_owner);

                let mut byref_sa_copy = [0u8; 24];
                VariantInit(byref_sa_copy.as_mut_ptr());
                assert_eq!(VariantCopy(byref_sa_copy.as_mut_ptr(), byref_sa.as_ptr()), crate::types::S_OK);
                assert_eq!(VariantCopyInd(ind_out.as_mut_ptr(), byref_sa.as_ptr()), crate::types::S_OK);
                assert_eq!((ind_out.as_ptr() as *const u16).read_unaligned(), VT_ARRAY | VT_I4);
                let ind_psa = (ind_out.as_ptr().add(8) as *const *mut u8).read_unaligned();
                assert_ne!(ind_psa, sa_owner);

                // Clearing both VT_BYREF variants must NOT destroy `sa_owner`.
                assert_eq!(VariantClear(byref_sa.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(byref_sa_copy.as_mut_ptr()), crate::types::S_OK);
                let mut check = 0i32;
                assert_eq!(SafeArrayGetElement(sa_owner, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                assert_eq!(check, 99);
                if clear_src_first {
                    assert_eq!(SafeArrayDestroy(sa_owner), crate::types::S_OK);
                    assert_eq!(SafeArrayGetElement(ind_psa, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                    assert_eq!(check, 99);
                    assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(ind_out.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(SafeArrayGetElement(sa_owner, &idx0, &mut check as *mut i32 as *mut c_void), crate::types::S_OK);
                    assert_eq!(check, 99);
                    assert_eq!(SafeArrayDestroy(sa_owner), crate::types::S_OK);
                }

                // VT_BYREF | VT_UNKNOWN: VariantCopy leaves refs=1; VariantCopyInd AddRefs to 2.
                let mut ref_obj = MockComObj { vtbl: com_vtbl.as_ptr(), refs: AtomicU32::new(1) };
                let mut ref_obj_ptr = &mut ref_obj as *mut MockComObj as *mut c_void;
                let mut byref_unk = [0u8; 24];
                VariantInit(byref_unk.as_mut_ptr());
                (byref_unk.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_UNKNOWN);
                (byref_unk.as_mut_ptr().add(8) as *mut *mut *mut c_void).write_unaligned(&mut ref_obj_ptr);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), byref_unk.as_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);
                assert_eq!(VariantCopyInd(dst.as_mut_ptr(), byref_unk.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr() as *const u16).read_unaligned(), VT_UNKNOWN);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 2);
                assert_eq!(VariantClear(byref_unk.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 2);
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(ref_obj.refs.load(Ordering::Acquire), 1);

                // VT_BYREF | VT_VARIANT pointing to an owned VT_BSTR resolves cleanly.
                let mut inner_bstr_v = [0u8; 24];
                VariantInit(inner_bstr_v.as_mut_ptr());
                (inner_bstr_v.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (inner_bstr_v.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(crate::strings::to_wide_z("Nested").as_ptr()));
                let mut byref_var = [0u8; 24];
                VariantInit(byref_var.as_mut_ptr());
                (byref_var.as_mut_ptr() as *mut u16).write_unaligned(VT_BYREF | VT_VARIANT);
                (byref_var.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(inner_bstr_v.as_mut_ptr());
                assert_eq!(VariantCopyInd(dst.as_mut_ptr(), byref_var.as_ptr()), crate::types::S_OK);
                assert_eq!((dst.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
                let resolved_b = (dst.as_ptr().add(8) as *const *const u16).read_unaligned();
                assert_ne!(resolved_b, (inner_bstr_v.as_ptr().add(8) as *const *const u16).read_unaligned());
                assert_eq!(VariantClear(byref_var.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(VariantClear(inner_bstr_v.as_mut_ptr()), crate::types::S_OK);
                assert_eq!(crate::strings::from_wide(resolved_b), "Nested");
                assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

                // 6. VT_RECORD: copies via IRecordInfo::RecordCreate + RecordCopy, clears via RecordDestroy + Release.
                let mut rec_info = MockRecInfo {
                    vtbl: ri_vtbl.as_ptr(),
                    refs: AtomicU32::new(1),
                    live_records: AtomicI32::new(0),
                };
                let rec_info_ptr = &mut rec_info as *mut MockRecInfo as *mut c_void;
                let rec0 = ri_record_create(&mut rec_info);
                (rec0 as *mut u64).write_unaligned(0xDEAD_BEEF_CAFE_BABE);
                VariantInit(src.as_mut_ptr());
                VariantInit(dst.as_mut_ptr());
                (src.as_mut_ptr() as *mut u16).write_unaligned(VT_RECORD);
                (src.as_mut_ptr().add(8) as *mut *mut c_void).write_unaligned(rec0);
                (src.as_mut_ptr().add(16) as *mut *mut c_void).write_unaligned(rec_info_ptr);

                assert_eq!(VariantCopy(dst.as_mut_ptr(), src.as_ptr()), crate::types::S_OK);
                let rec1 = (dst.as_ptr().add(8) as *const *mut c_void).read_unaligned();
                assert_ne!(rec0, rec1);
                assert_eq!(rec_info.refs.load(Ordering::Acquire), 2);
                assert_eq!(rec_info.live_records.load(Ordering::Acquire), 2);

                if clear_src_first {
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(rec_info.live_records.load(Ordering::Acquire), 1);
                    assert_eq!((rec1 as *const u64).read_unaligned(), 0xDEAD_BEEF_CAFE_BABE);
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                } else {
                    assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
                    assert_eq!(rec_info.live_records.load(Ordering::Acquire), 1);
                    assert_eq!((rec0 as *const u64).read_unaligned(), 0xDEAD_BEEF_CAFE_BABE);
                    assert_eq!(VariantClear(src.as_mut_ptr()), crate::types::S_OK);
                }
                assert_eq!(rec_info.refs.load(Ordering::Acquire), 0);
                assert_eq!(rec_info.live_records.load(Ordering::Acquire), 0);

                // Invalid VT_RECORD (non-null pvRecord with null pRecInfo) fails loudly with DISP_E_BADVARTYPE.
                let mut bad_rec = [0u8; 24];
                VariantInit(bad_rec.as_mut_ptr());
                (bad_rec.as_mut_ptr() as *mut u16).write_unaligned(VT_RECORD);
                (bad_rec.as_mut_ptr().add(8) as *mut usize).write_unaligned(0x1234);
                assert_eq!(VariantCopy(dst.as_mut_ptr(), bad_rec.as_ptr()), DISP_E_BADVARTYPE);

                // 7. SafeArrayPutElement / SafeArrayGetElement deep-copy BSTRs, AddRef COM, and copy VARIANTs.
                let sa_b = SafeArrayCreateVector(VT_BSTR, 0, 1);
                let idx0 = 0i32;
                let src_b0 = SysAllocString(crate::strings::to_wide_z("first").as_ptr());
                let src_b1 = SysAllocString(crate::strings::to_wide_z("second").as_ptr());
                assert_eq!(SafeArrayPutElement(sa_b, &idx0, src_b0 as *const c_void), crate::types::S_OK);
                // Overwriting replaces and frees the first internal copy.
                assert_eq!(SafeArrayPutElement(sa_b, &idx0, src_b1 as *const c_void), crate::types::S_OK);
                SysFreeString(src_b0);
                SysFreeString(src_b1);
                let mut got_b: *mut u16 = std::ptr::null_mut();
                assert_eq!(
                    SafeArrayGetElement(sa_b, &idx0, &mut got_b as *mut *mut u16 as *mut c_void),
                    crate::types::S_OK
                );
                assert!(!got_b.is_null());
                if clear_src_first {
                    assert_eq!(SafeArrayDestroy(sa_b), crate::types::S_OK);
                    assert_eq!(crate::strings::from_wide(got_b), "second");
                    SysFreeString(got_b);
                } else {
                    assert_eq!(crate::strings::from_wide(got_b), "second");
                    SysFreeString(got_b);
                    assert_eq!(SafeArrayDestroy(sa_b), crate::types::S_OK);
                }

                // SafeArrayPutElement / SafeArrayGetElement on VT_UNKNOWN: AddRef on put & get, Release on overwrite/destroy.
                let sa_u = SafeArrayCreateVector(VT_UNKNOWN, 0, 1);
                let mut com_elem = MockComObj { vtbl: com_vtbl.as_ptr(), refs: AtomicU32::new(1) };
                let com_ptr = &mut com_elem as *mut MockComObj as *mut c_void;
                assert_eq!(SafeArrayPutElement(sa_u, &idx0, com_ptr), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                // Self-overwrite preserves refcount cleanly.
                assert_eq!(SafeArrayPutElement(sa_u, &idx0, com_ptr), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                let mut got_u: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    SafeArrayGetElement(sa_u, &idx0, &mut got_u as *mut *mut c_void as *mut c_void),
                    crate::types::S_OK
                );
                assert_eq!(got_u, com_ptr);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 3);
                assert_eq!(SafeArrayDestroy(sa_u), crate::types::S_OK);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 2);
                crate::com::com_call_release(got_u);
                assert_eq!(com_elem.refs.load(Ordering::Acquire), 1);

                // SafeArrayPutElement / SafeArrayGetElement on VT_VARIANT with owned BSTR.
                let sa_v = SafeArrayCreateVector(VT_VARIANT, 0, 1);
                let mut elem_v = [0u8; 24];
                VariantInit(elem_v.as_mut_ptr());
                (elem_v.as_mut_ptr() as *mut u16).write_unaligned(VT_BSTR);
                (elem_v.as_mut_ptr().add(8) as *mut *mut u16)
                    .write_unaligned(SysAllocString(crate::strings::to_wide_z("var-in-sa").as_ptr()));
                assert_eq!(SafeArrayPutElement(sa_v, &idx0, elem_v.as_ptr() as *const c_void), crate::types::S_OK);
                assert_eq!(VariantClear(elem_v.as_mut_ptr()), crate::types::S_OK);
                let mut got_v = [0u8; 24];
                assert_eq!(SafeArrayGetElement(sa_v, &idx0, got_v.as_mut_ptr() as *mut c_void), crate::types::S_OK);
                assert_eq!(SafeArrayDestroy(sa_v), crate::types::S_OK);
                assert_eq!((got_v.as_ptr() as *const u16).read_unaligned(), VT_BSTR);
                let got_vb = (got_v.as_ptr().add(8) as *const *const u16).read_unaligned();
                assert_eq!(crate::strings::from_wide(got_vb), "var-in-sa");
                assert_eq!(VariantClear(got_v.as_mut_ptr()), crate::types::S_OK);

                // 8. VariantChangeType propagates DISP_E_ARRAYISLOCKED without clobbering locked dst.
                let locked_sa = SafeArrayCreateVector(VT_I4, 0, 1);
                assert_eq!(SafeArrayLock(locked_sa), crate::types::S_OK);
                let mut locked_dst = [0u8; 24];
                VariantInit(locked_dst.as_mut_ptr());
                (locked_dst.as_mut_ptr() as *mut u16).write_unaligned(VT_ARRAY | VT_I4);
                (locked_dst.as_mut_ptr().add(8) as *mut *mut u8).write_unaligned(locked_sa);
                let mut src_num = [0u8; 24];
                VariantInit(src_num.as_mut_ptr());
                (src_num.as_mut_ptr() as *mut u16).write_unaligned(VT_I4);
                (src_num.as_mut_ptr().add(8) as *mut i32).write_unaligned(123);
                assert_eq!(
                    VariantChangeType(locked_dst.as_mut_ptr(), src_num.as_ptr(), 0, VT_BSTR),
                    DISP_E_ARRAYISLOCKED
                );
                assert_eq!((locked_dst.as_ptr() as *const u16).read_unaligned(), VT_ARRAY | VT_I4);
                assert_eq!((locked_dst.as_ptr().add(8) as *const *mut u8).read_unaligned(), locked_sa);
                assert_eq!(SafeArrayUnlock(locked_sa), crate::types::S_OK);
                assert_eq!(VariantClear(locked_dst.as_mut_ptr()), crate::types::S_OK);
            }
        }
    }

    #[test]
    fn error_info_thread_local_refcount_and_ordinals() {
        use std::sync::atomic::{AtomicU32, Ordering};

        #[repr(C)]
        struct MockErrInfo {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        unsafe extern "win64" fn mock_qi(_this: *mut MockErrInfo, _iid: *const u8, _out: *mut *mut c_void) -> i32 {
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn mock_addref(this: *mut MockErrInfo) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn mock_release(this: *mut MockErrInfo) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }

        let vtbl = [
            mock_qi as *const () as usize,
            mock_addref as *const () as usize,
            mock_release as *const () as usize,
        ];

        unsafe {
            // Ordinal #200 and #201 resolve to GetErrorInfo / SetErrorInfo.
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 200),
                crate::lookup("oleaut32.dll", "GetErrorInfo")
            );
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 201),
                crate::lookup("oleaut32.dll", "SetErrorInfo")
            );
            assert!(crate::lookup_ordinal("oleaut32.dll", 200).is_some());
            assert!(crate::lookup_ordinal("oleaut32.dll", 201).is_some());

            // Clear any prior state, verify empty -> S_FALSE + NULL (including unaligned output).
            assert_eq!(SetErrorInfo(0, std::ptr::null_mut()), crate::types::S_OK);
            let mut raw_out = [0xFFu8; std::mem::size_of::<*mut c_void>() + 1];
            let odd_out = raw_out.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
            assert!(std::ptr::read_unaligned(odd_out).is_null());

            // Invalid reserved arg or null out-pointer fails with E_INVALIDARG.
            assert_eq!(SetErrorInfo(1, std::ptr::null_mut()), crate::types::E_INVALIDARG);
            assert_eq!(GetErrorInfo(1, odd_out), crate::types::E_INVALIDARG);
            assert_eq!(GetErrorInfo(0, std::ptr::null_mut()), crate::types::E_INVALIDARG);

            // SetErrorInfo AddRefs; self-assignment preserves refcount; GetErrorInfo transfers ownership and clears slot.
            let mut obj1 = MockErrInfo { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1) };
            let mut obj2 = MockErrInfo { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1) };
            let p1 = &mut obj1 as *mut MockErrInfo as *mut c_void;
            let p2 = &mut obj2 as *mut MockErrInfo as *mut c_void;

            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            // Replacing with obj2 AddRefs obj2 and Releases obj1.
            assert_eq!(SetErrorInfo(0, p2), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);

            // Another thread sees an empty slot (thread-local isolation).
            let other_res = std::thread::spawn(|| {
                let mut out: *mut c_void = 0x1234usize as *mut c_void;
                let hr = GetErrorInfo(0, &mut out);
                (hr, out as usize)
            })
            .join()
            .unwrap();
            assert_eq!(other_res, (crate::types::S_FALSE, 0));

            // Original thread retrieves obj2 with ownership transferred (no extra AddRef), leaving slot empty.
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(odd_out), p2);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
            assert!(std::ptr::read_unaligned(odd_out).is_null());
            crate::com::com_call_release(p2);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 1);

            // Worker thread exiting with an unretrieved IErrorInfo automatically releases it on teardown.
            let p1_addr = p1 as usize;
            std::thread::spawn(move || {
                assert_eq!(SetErrorInfo(0, p1_addr as *mut c_void), crate::types::S_OK);
            })
            .join()
            .unwrap();
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);

            // CoUninitialize reaching zero clears and releases the thread's IErrorInfo.
            assert_eq!(crate::misc::ole32::CoInitializeEx(std::ptr::null_mut(), 0), crate::types::S_OK);
            assert_eq!(SetErrorInfo(0, p1), crate::types::S_OK);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            crate::misc::ole32::CoUninitialize();
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);
            assert_eq!(GetErrorInfo(0, odd_out), crate::types::S_FALSE);
        }
    }

    #[test]
    fn bstr_odd_byte_len_safearray_validation_and_variant_time() {
        unsafe {
            // 1. Odd-byte-length BSTR must not trigger unaligned write UB and reports exact byte/char lens.
            let b = SysAllocStringByteLen(b"abc".as_ptr(), 3);
            assert!(!b.is_null());
            assert_eq!(SysStringByteLen(b), 3);
            assert_eq!(SysStringLen(b), 1);
            assert_eq!(std::slice::from_raw_parts(b as *const u8, 5), &[b'a', b'b', b'c', 0, 0]);
            SysFreeString(b);

            // 2. SafeArrayCreate rejects invalid VARTYPEs, sizes VT_DECIMAL as 16 bytes,
            //    and SafeArrayUnlock on unlocked array returns E_UNEXPECTED.
            let mut bound = [0u8; 8];
            (bound.as_mut_ptr() as *mut u32).write_unaligned(2);
            (bound.as_mut_ptr().add(4) as *mut i32).write_unaligned(0);
            assert!(SafeArrayCreate(u16::MAX, 1, bound.as_ptr()).is_null());
            assert!(SafeArrayCreate(VT_EMPTY, 1, bound.as_ptr()).is_null());
            assert!(SafeArrayCreate(VT_NULL, 1, bound.as_ptr()).is_null());

            let dec_sa = SafeArrayCreate(VT_DECIMAL, 1, bound.as_ptr());
            assert!(!dec_sa.is_null());
            assert_eq!(SafeArrayGetElemsize(dec_sa), 16);
            assert_eq!(SafeArrayUnlock(dec_sa), E_UNEXPECTED);
            assert_eq!(SafeArrayLock(dec_sa), crate::types::S_OK);
            assert_eq!(SafeArrayDestroy(dec_sa), DISP_E_ARRAYISLOCKED);
            assert_eq!(SafeArrayUnlock(dec_sa), crate::types::S_OK);
            assert_eq!(SafeArrayUnlock(dec_sa), E_UNEXPECTED);
            assert_eq!(SafeArrayDestroy(dec_sa), crate::types::S_OK);

            // 3. SystemTimeToVariantTime & VariantTimeToSystemTime (positive, negative, Y2K, bounds).
            let mut dt = 0.0f64;
            // 1980-01-01 00:00:00 -> 29221.0
            let st_1980: [u16; 8] = [1980, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_1980.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 29_221.0);

            // 1899-12-29 06:00:00 -> -1.25 (negative OLE DATE fractional sign convention)
            let st_neg: [u16; 8] = [1899, 12, 0, 29, 6, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_neg.as_ptr(), &mut dt), 1);
            assert!((dt - (-1.25)).abs() < 1e-12);

            let mut out_st = [0u16; 8];
            assert_eq!(variant_time_to_system_time_impl(-1.25, out_st.as_mut_ptr()), 1);
            assert_eq!(out_st, [1899, 12, 5, 29, 6, 0, 0, 0]); // Friday

            // 9999-12-31 23:59:59 from 2958465.999999
            assert_eq!(variant_time_to_system_time_impl(2_958_465.999_999, out_st.as_mut_ptr()), 1);
            assert_eq!(out_st, [9999, 12, 5, 31, 23, 59, 59, 0]);

            // Two-digit Y2K window (1903+): 0 -> 2000-01-01 (36526.0), 50 -> 1950-01-01 (18264.0)
            let st_y0: [u16; 8] = [0, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_y0.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 36_526.0);
            let st_y50: [u16; 8] = [50, 1, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st_y50.as_ptr(), &mut dt), 1);
            assert_eq!(dt, 18_264.0);

            // Invalid month/day/year and out-of-range dates fail cleanly.
            let bad_month: [u16; 8] = [2024, 13, 0, 1, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(bad_month.as_ptr(), &mut dt), 0);
            let bad_leap: [u16; 8] = [1900, 2, 0, 29, 0, 0, 0, 0];
            assert_eq!(SystemTimeToVariantTime(bad_leap.as_ptr(), &mut dt), 0);
            assert_eq!(variant_time_to_system_time_impl(f64::NAN, out_st.as_mut_ptr()), 0);
            assert_eq!(variant_time_to_system_time_impl(3_000_000.0, out_st.as_mut_ptr()), 0);

            // Export lookup + ordinal #185 resolve to the bridged entry.
            assert_eq!(
                crate::lookup("oleaut32.dll", "VariantTimeToSystemTime"),
                Some(crate::bridge_entry!(variant_time_to_system_time_impl))
            );
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 185),
                Some(crate::bridge_entry!(variant_time_to_system_time_impl))
            );
        }
    }

    #[test]
    fn wine_11_23_variant_change_type_ex_deep_coercions() {
        use std::sync::atomic::{AtomicU32, Ordering};

        #[repr(C)]
        struct MockDispObj {
            vtbl: *const usize,
            refs: AtomicU32,
            supports_disp: bool,
        }
        unsafe extern "win64" fn m_qi(this: *mut MockDispObj, riid: *const u8, ppv: *mut *mut c_void) -> i32 {
            let Some(g) = crate::com::read_guid_from_bytes(riid) else {
                return crate::types::E_POINTER;
            };
            if g == crate::com::IID_IUnknown || (g == crate::com::IID_IDispatch && (*this).supports_disp) {
                (*this).refs.fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                crate::types::S_OK
            } else {
                std::ptr::write_unaligned(ppv, std::ptr::null_mut());
                crate::types::E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn m_add_ref(this: *mut MockDispObj) -> u32 {
            (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn m_release(this: *mut MockDispObj) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1
        }
        let vtbl = [m_qi as *const () as usize, m_add_ref as *const () as usize, m_release as *const () as usize];

        unsafe {
            // 1. VT_EMPTY -> VT_BSTR yields empty string "" (not "0").
            let mut empty = [0u8; 24];
            let mut dst = [0u8; 24];
            VariantInit(empty.as_mut_ptr());
            VariantInit(dst.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), empty.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            let b = std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16);
            assert_eq!(crate::strings::from_wide(b), "");
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 2. VT_BYREF | VT_I4 -> VT_BSTR & VT_BYREF | VT_VARIANT -> VT_R8.
            let mut num_i4 = -1234i32;
            let mut byref = [0u8; 24];
            VariantInit(byref.as_mut_ptr());
            std::ptr::write_unaligned(byref.as_mut_ptr() as *mut u16, VT_BYREF | VT_I4);
            std::ptr::write_unaligned(byref.as_mut_ptr().add(8) as *mut *mut i32, &mut num_i4);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), byref.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-1234"
            );
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 3. VT_BOOL -> VT_BSTR respects VARIANT_ALPHABOOL vs default numeric "-1"/"0".
            let mut vbool = [0u8; 24];
            VariantInit(vbool.as_mut_ptr());
            std::ptr::write_unaligned(vbool.as_mut_ptr() as *mut u16, VT_BOOL);
            std::ptr::write_unaligned(vbool.as_mut_ptr().add(8) as *mut i16, -1);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vbool.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-1"
            );
            assert_eq!(
                VariantChangeTypeEx(dst.as_mut_ptr(), vbool.as_ptr(), 0, VARIANT_ALPHABOOL, VT_BSTR),
                crate::types::S_OK
            );
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "True"
            );
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 4. VT_CY <-> VT_BSTR <-> VT_DECIMAL <-> VT_I4.
            let mut vcy = [0u8; 24];
            VariantInit(vcy.as_mut_ptr());
            std::ptr::write_unaligned(vcy.as_mut_ptr() as *mut u16, VT_CY);
            std::ptr::write_unaligned(vcy.as_mut_ptr().add(8) as *mut i64, -123_4500); // -123.45
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vcy.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "-123.45"
            );
            let mut vdec = [0u8; 24];
            VariantInit(vdec.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vdec.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_DECIMAL), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(vdec.as_ptr() as *const u16), VT_DECIMAL);
            assert_eq!(vdec[2], 2); // scale = 2
            assert_eq!(vdec[3], 0x80); // negative
            assert_eq!(std::ptr::read_unaligned(vdec.as_ptr().add(8) as *const u64), 12345);
            let mut vcy2 = [0u8; 24];
            VariantInit(vcy2.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vcy2.as_mut_ptr(), vdec.as_ptr(), 0, 0, VT_CY), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(vcy2.as_ptr().add(8) as *const i64), -123_4500);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 5. VT_DATE <-> VT_BSTR round-trip & overflow check.
            let mut vdate = [0u8; 24];
            VariantInit(vdate.as_mut_ptr());
            let mut dt_val = 0.0f64;
            let st: [u16; 8] = [2024, 3, 0, 15, 14, 30, 0, 0];
            assert_eq!(SystemTimeToVariantTime(st.as_ptr(), &mut dt_val), 1);
            std::ptr::write_unaligned(vdate.as_mut_ptr() as *mut u16, VT_DATE);
            std::ptr::write_unaligned(vdate.as_mut_ptr().add(8) as *mut f64, dt_val);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vdate.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            assert_eq!(
                crate::strings::from_wide(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const *const u16)),
                "3/15/2024 2:30:00 PM"
            );
            let mut vdate2 = [0u8; 24];
            VariantInit(vdate2.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(vdate2.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_DATE), crate::types::S_OK);
            assert!((std::ptr::read_unaligned(vdate2.as_ptr().add(8) as *const f64) - dt_val).abs() < 1e-9);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);

            // 6. VT_BSTR hex/octal parsing & VT_R4 overflow & invalid VARTYPE.
            let mut vhex = [0u8; 24];
            VariantInit(vhex.as_mut_ptr());
            std::ptr::write_unaligned(vhex.as_mut_ptr() as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(
                vhex.as_mut_ptr().add(8) as *mut *mut u16,
                SysAllocString(crate::strings::to_wide_z("  &HFF ").as_ptr()),
            );
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhex.as_ptr(), 0, 0, VT_I4), crate::types::S_OK);
            assert_eq!(std::ptr::read_unaligned(dst.as_ptr().add(8) as *const i32), 255);
            assert_eq!(VariantClear(vhex.as_mut_ptr()), crate::types::S_OK);

            let mut vhuge = [0u8; 24];
            VariantInit(vhuge.as_mut_ptr());
            std::ptr::write_unaligned(vhuge.as_mut_ptr() as *mut u16, VT_R8);
            std::ptr::write_unaligned(vhuge.as_mut_ptr().add(8) as *mut f64, 1e40);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhuge.as_ptr(), 0, 0, VT_R4), DISP_E_OVERFLOW);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vhuge.as_ptr(), 0, 0, VT_BYREF | VT_I4), DISP_E_BADVARTYPE);

            // 7. VT_UNKNOWN <-> VT_DISPATCH via QueryInterface.
            let mut obj_ok = MockDispObj { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1), supports_disp: true };
            let mut obj_no = MockDispObj { vtbl: vtbl.as_ptr(), refs: AtomicU32::new(1), supports_disp: false };
            let mut vunk = [0u8; 24];
            VariantInit(vunk.as_mut_ptr());
            std::ptr::write_unaligned(vunk.as_mut_ptr() as *mut u16, VT_UNKNOWN);
            std::ptr::write_unaligned(vunk.as_mut_ptr().add(8) as *mut *mut c_void, &mut obj_ok as *mut _ as *mut c_void);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vunk.as_ptr(), 0, 0, VT_DISPATCH), crate::types::S_OK);
            assert_eq!(obj_ok.refs.load(Ordering::Acquire), 2);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(obj_ok.refs.load(Ordering::Acquire), 1);

            std::ptr::write_unaligned(vunk.as_mut_ptr().add(8) as *mut *mut c_void, &mut obj_no as *mut _ as *mut c_void);
            assert_eq!(VariantChangeTypeEx(dst.as_mut_ptr(), vunk.as_ptr(), 0, 0, VT_DISPATCH), DISP_E_TYPEMISMATCH);

            // 8. (VT_ARRAY | VT_UI1) <-> VT_BSTR via VariantChangeTypeEx, VectorFromBstr, BstrFromVector.
            let mut vb = [0u8; 24];
            VariantInit(vb.as_mut_ptr());
            std::ptr::write_unaligned(vb.as_mut_ptr() as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(
                vb.as_mut_ptr().add(8) as *mut *mut u16,
                SysAllocStringByteLen(b"ABCD".as_ptr(), 4),
            );
            assert_eq!(
                VariantChangeTypeEx(dst.as_mut_ptr(), vb.as_ptr(), 0, 0, VT_ARRAY | VT_UI1),
                crate::types::S_OK
            );
            assert_eq!(std::ptr::read_unaligned(dst.as_ptr() as *const u16), VT_ARRAY | VT_UI1);
            let mut round = [0u8; 24];
            VariantInit(round.as_mut_ptr());
            assert_eq!(VariantChangeTypeEx(round.as_mut_ptr(), dst.as_ptr(), 0, 0, VT_BSTR), crate::types::S_OK);
            let rb = std::ptr::read_unaligned(round.as_ptr().add(8) as *const *mut u16);
            assert_eq!(SysStringByteLen(rb), 4);
            assert_eq!(std::slice::from_raw_parts(rb as *const u8, 4), b"ABCD");
            assert_eq!(VariantClear(vb.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(VariantClear(dst.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(VariantClear(round.as_mut_ptr()), crate::types::S_OK);
        }
    }

    #[test]
    fn wine_11_23_safearray_redim_vartype_iid_record_and_multidim() {
        unsafe {
            // 1. SafeArrayGetVartype & SafeArraySetIID / GetIID
            let sa_i4 = SafeArrayCreateVector(VT_I4, -5, 3);
            let mut vt_out: u16 = 0;
            assert_eq!(SafeArrayGetVartype(sa_i4, &mut vt_out), crate::types::S_OK);
            assert_eq!(vt_out, VT_I4);

            let custom_iid = crate::com::IID_IShellItem2.to_bytes();
            let sa_unk = SafeArrayCreateVectorEx(VT_UNKNOWN, 0, 2, custom_iid.as_ptr() as *mut c_void);
            assert!(!sa_unk.is_null());
            assert_eq!(SafeArrayGetVartype(sa_unk, &mut vt_out), crate::types::S_OK);
            assert_eq!(vt_out, VT_UNKNOWN);
            let mut got_iid = [0u8; 16];
            assert_eq!(SafeArrayGetIID(sa_unk, got_iid.as_mut_ptr()), crate::types::S_OK);
            assert_eq!(got_iid, custom_iid);
            assert_eq!(SafeArrayDestroy(sa_unk), crate::types::S_OK);

            // 2. SafeArrayRedim grow & shrink + lock/fixedsize guards.
            for i in 0..3i32 {
                let idx = -5 + i;
                let val = (i + 1) * 100;
                assert_eq!(SafeArrayPutElement(sa_i4, &idx, &val as *const i32 as *const c_void), crate::types::S_OK);
            }
            // Grow to 5 elements with new lLbound = 10.
            let mut new_b = [0u8; 8];
            new_b[0..4].copy_from_slice(&5u32.to_le_bytes());
            new_b[4..8].copy_from_slice(&10i32.to_le_bytes());
            assert_eq!(SafeArrayLock(sa_i4), crate::types::S_OK);
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), DISP_E_ARRAYISLOCKED);
            assert_eq!(SafeArrayUnlock(sa_i4), crate::types::S_OK);
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), crate::types::S_OK);
            let mut lb = 0i32;
            let mut ub = 0i32;
            assert_eq!(SafeArrayGetLBound(sa_i4, 1, &mut lb), crate::types::S_OK);
            assert_eq!(SafeArrayGetUBound(sa_i4, 1, &mut ub), crate::types::S_OK);
            assert_eq!((lb, ub), (10, 14));
            for (k, expected) in [(10, 100), (11, 200), (12, 300), (13, 0), (14, 0)] {
                let mut got = -1i32;
                assert_eq!(SafeArrayGetElement(sa_i4, &k, &mut got as *mut i32 as *mut c_void), crate::types::S_OK);
                assert_eq!(got, expected);
            }
            // Shrink to 2 elements.
            new_b[0..4].copy_from_slice(&2u32.to_le_bytes());
            assert_eq!(SafeArrayRedim(sa_i4, new_b.as_ptr()), crate::types::S_OK);
            assert_eq!(SafeArrayGetUBound(sa_i4, 1, &mut ub), crate::types::S_OK);
            assert_eq!(ub, 11);
            assert_eq!(SafeArrayDestroy(sa_i4), crate::types::S_OK);

            // 3. Multi-dimensional negative bounds & SafeArrayCopyData.
            let mut b2d = [0u8; 16];
            // Dim 1: 2 elems, lLbound = -3 (-3, -2); Dim 2: 3 elems, lLbound = -1 (-1, 0, 1)
            b2d[0..4].copy_from_slice(&2u32.to_le_bytes());
            b2d[4..8].copy_from_slice(&(-3i32).to_le_bytes());
            b2d[8..12].copy_from_slice(&3u32.to_le_bytes());
            b2d[12..16].copy_from_slice(&(-1i32).to_le_bytes());
            let sa2 = SafeArrayCreate(VT_I4, 2, b2d.as_ptr());
            let sa2_dst = SafeArrayCreate(VT_I4, 2, b2d.as_ptr());
            assert!(!sa2.is_null() && !sa2_dst.is_null());
            let idx = [-2i32, 1i32];
            let v = 4242i32;
            assert_eq!(SafeArrayPutElement(sa2, idx.as_ptr(), &v as *const i32 as *const c_void), crate::types::S_OK);
            let bad_idx = [-4i32, 0i32];
            let mut got = 0i32;
            assert_eq!(SafeArrayGetElement(sa2, bad_idx.as_ptr(), &mut got as *mut i32 as *mut c_void), DISP_E_BADINDEX);
            assert_eq!(SafeArrayCopyData(sa2, sa2_dst), crate::types::S_OK);
            assert_eq!(SafeArrayGetElement(sa2_dst, idx.as_ptr(), &mut got as *mut i32 as *mut c_void), crate::types::S_OK);
            assert_eq!(got, 4242);
            assert_eq!(SafeArrayDestroy(sa2), crate::types::S_OK);
            assert_eq!(SafeArrayDestroy(sa2_dst), crate::types::S_OK);

            // 4. Verify newly added ordinals resolve cleanly.
            for (ord, name) in [
                (36, "SafeArrayAllocDescriptor"),
                (40, "SafeArrayRedim"),
                (41, "SafeArrayAllocDescriptorEx"),
                (77, "SafeArrayGetVartype"),
                (412, "SafeArrayCopyData"),
                (413, "VectorFromBstr"),
                (414, "BstrFromVector"),
            ] {
                assert_eq!(crate::lookup_ordinal("oleaut32.dll", ord), crate::lookup("oleaut32.dll", name));
                assert!(crate::lookup("oleaut32.dll", name).is_some());
            }
        }
    }
}
