//! NT 4.0 native property-set handle APIs (`propapi.h`, `propset.h`,
//! `propstm.hxx`, `stgvarb.hxx`) over guest-supplied `CMappedStream`
//! (`NTMAPPEDSTREAM`) and `PMemoryAllocator` (`NTMEMORYALLOCATOR`) objects
//! using the MS-OLEPS / OLE Appendix B binary property-set stream format.
//!
//! Exports implemented here (10 verified NT 4.0 `ntdll.dll` routines):
//! - `RtlCreatePropertySet`, `RtlClosePropertySet`, `RtlFlushPropertySet`,
//!   `RtlQueryPropertySet`, `RtlSetPropertySetClassId`
//! - `RtlSetProperties`, `RtlQueryProperties`, `RtlEnumerateProperties`
//! - `RtlQueryPropertyNames`, `RtlSetPropertyNames`
//!
//! `RtlSetPropertyClassId` is intentionally omitted: it does not appear in
//! Windows NT 4.0 `ntdll.dll` exports, OpenNT `propapi.h` / `ntdlldef.src`,
//! or any public Windows header, so it has no verified ABI.

use super::{
    RtlAllocateHeap, RtlFreeHeap, STATUS_ACCESS_DENIED, STATUS_BUFFER_OVERFLOW,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_SUCCESS,
};
use crate::com::Guid;
use crate::heap::process_heap;
use crate::kernel32::memory::{
    self, inaccessible, read_terminated_bytes, MEM_COMMIT, PAGE_EXECUTE, PAGE_EXECUTE_READ,
};
use crate::kernel32::string::{GetACP, MultiByteToWideChar, WideCharToMultiByte};
use crate::misc::coml2::{
    FMTID_DocSummaryInformation, FMTID_UserDefinedProperties, PROPSPEC, STATPROPSETSTG,
};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString};
use crate::types::{FILETIME, NTSTATUS};
use crate::unwind::is_validated_guest_callback_target;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{LazyLock, Mutex};

const STATUS_INSUFFICIENT_RESOURCES: NTSTATUS = 0xC000_009Au32 as i32;
const STATUS_INTERNAL_DB_CORRUPTION: NTSTATUS = 0xC000_00E4u32 as i32;
const STATUS_PROPSET_NOT_FOUND: NTSTATUS = 0xC000_0230u32 as i32;

const CREATEPROP_READ: u16 = 0x0000;
const CREATEPROP_WRITE: u16 = 0x0001;
const CREATEPROP_CREATE: u16 = 0x0002;
const CREATEPROP_CREATEIF: u16 = 0x0003;
const CREATEPROP_DELETE: u16 = 0x0004;
const CREATEPROP_MODEMASK: u16 = 0x000f;
const CREATEPROP_NONSIMPLE: u16 = 0x0010;
const CREATEPROP_VALID_MASK: u16 = CREATEPROP_MODEMASK | CREATEPROP_NONSIMPLE;

const ENUMPROP_NONAMES: u32 = 0x0000_0001;

const PROPSETFLAG_NONSIMPLE: u32 = 0x0000_0001;
const PROPSETFLAG_ANSI: u32 = 0x0000_0002;

const CBMAXPROPSETSTREAM: usize = 256 * 1024;
const CCH_MAXPROPNAME: usize = 255;

const PROPSET_BYTEORDER: u16 = 0xFFFE;
const OSKIND_WIN32_NT4: u32 = (0x0002 << 16) | 0x0004;

const CP_WINUNICODE: u16 = 1200;
const CP_UTF8: u16 = 65001;

const PID_DICTIONARY: u32 = 0;
const PID_CODEPAGE: u32 = 1;
const PID_FIRST_USABLE: u32 = 2;
const PID_LOCALE: u32 = 0x8000_0000;
const PID_MIN_READONLY: u32 = 0x8000_0000;
const PID_ILLEGAL: u32 = 0xFFFF_FFFF;
const MAXULONG: u32 = 0xFFFF_FFFF;

const PRSPEC_LPWSTR: u32 = 0;
const PRSPEC_PROPID: u32 = 1;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_DECIMAL: u16 = 14;
const VT_UI4: u16 = 19;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CF: u16 = 71;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;

const MAX_DEPTH: usize = 16;
const MAX_LEN: usize = u32::MAX as usize;
const HEADER_SIZE: usize = 28;
const FORMAT_OFFSET_SIZE: usize = 20;

const _: () = assert!(size_of::<PROPSPEC>() == 16);
const _: () = assert!(size_of::<STATPROPSETSTG>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct INDIRECTPROPERTY {
    pub index: u32,
    pub _pad0: u32,
    pub posz_name: *mut u16,
}
const _: () = assert!(size_of::<INDIRECTPROPERTY>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STATPROPSTG {
    pub lpwstr_name: *mut u16,
    pub propid: u32,
    pub vt: u16,
    pub _pad0: u16,
}
const _: () = assert!(size_of::<STATPROPSTG>() == 16);

type NtResult<T> = std::result::Result<T, NTSTATUS>;

fn is_indirect_vt(vt: u16) -> bool {
    matches!(
        vt,
        VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT
    )
}

fn is_valid_user_pid(pid: u32) -> bool {
    (PID_FIRST_USABLE..PID_MIN_READONLY).contains(&pid)
}

// ---------------------------------------------------------------------------
// Guest memory & vtable validation
// ---------------------------------------------------------------------------

fn span(ptr: *const u8, len: usize, write: bool) -> NtResult<()> {
    if len != 0
        && (ptr.is_null()
            || len > MAX_LEN
            || (ptr as usize).checked_add(len).is_none()
            || inaccessible(ptr as usize, len, write).is_some())
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

fn product(a: usize, b: usize) -> NtResult<usize> {
    a.checked_mul(b)
        .filter(|&v| v <= MAX_LEN)
        .ok_or(STATUS_INVALID_PARAMETER)
}

fn validate_function(target: usize) -> NtResult<usize> {
    if target == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if is_validated_guest_callback_target(target) {
        return if cfg!(target_arch = "x86_64") || crate::has_guest_dispatcher() {
            Ok(target)
        } else {
            Err(STATUS_INVALID_PARAMETER)
        };
    }
    if !crate::is_unregistered_host_text(target)
        && memory::query(target).is_some_and(|region| {
            region.state == MEM_COMMIT
                && matches!(region.protect, PAGE_EXECUTE | PAGE_EXECUTE_READ)
        })
    {
        return Ok(target);
    }
    Err(STATUS_INVALID_PARAMETER)
}

unsafe fn vtable_method(object: *mut c_void, slot: usize) -> NtResult<usize> {
    span(object.cast(), 8, false)?;
    let vtable = object.cast::<*const usize>().read_unaligned();
    let len = slot
        .checked_add(1)
        .and_then(|n| n.checked_mul(8))
        .ok_or(STATUS_INVALID_PARAMETER)?;
    span(vtable.cast(), len, false)?;
    validate_function(vtable.add(slot).read_unaligned())
}

fn zeros<T: Default + Clone>(n: usize) -> NtResult<Vec<T>> {
    product(n, size_of::<T>())?;
    let mut out = Vec::new();
    out.try_reserve_exact(n)
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    out.resize(n, T::default());
    Ok(out)
}

fn append_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> NtResult<()> {
    if bytes.len() > MAX_LEN - out.len() {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    out.try_reserve(bytes.len())
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn pad4(out: &mut Vec<u8>) -> NtResult<()> {
    let rem = (4 - out.len() % 4) % 4;
    append_bytes(out, &[0u8; 3][..rem])
}

// ---------------------------------------------------------------------------
// CMappedStream guest wrapper (propstm.hxx slots 0..17)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct MappedStream(*mut c_void);

unsafe impl Send for MappedStream {}

impl MappedStream {
    const SLOT_OPEN: usize = 0;
    const SLOT_CLOSE: usize = 1;
    const SLOT_REOPEN: usize = 2;
    const SLOT_MAP: usize = 4;
    const SLOT_UNMAP: usize = 5;
    const SLOT_FLUSH: usize = 6;
    const SLOT_GET_SIZE: usize = 7;
    const SLOT_SET_SIZE: usize = 8;
    const SLOT_LOCK: usize = 9;
    const SLOT_UNLOCK: usize = 10;
    const SLOT_QUERY_TIMESTAMPS: usize = 11;
    const SLOT_IS_WRITEABLE: usize = 14;
    const SLOT_IS_MODIFIED: usize = 15;
    const SLOT_SET_MODIFIED: usize = 16;

    unsafe fn preflight_required(self) -> NtResult<()> {
        for slot in [
            Self::SLOT_OPEN,
            Self::SLOT_CLOSE,
            Self::SLOT_REOPEN,
            Self::SLOT_MAP,
            Self::SLOT_UNMAP,
            Self::SLOT_FLUSH,
            Self::SLOT_GET_SIZE,
            Self::SLOT_SET_SIZE,
            Self::SLOT_LOCK,
            Self::SLOT_UNLOCK,
            Self::SLOT_QUERY_TIMESTAMPS,
            Self::SLOT_IS_WRITEABLE,
            Self::SLOT_IS_MODIFIED,
            Self::SLOT_SET_MODIFIED,
        ] {
            vtable_method(self.0, slot)?;
        }
        Ok(())
    }

    unsafe fn open(self, np: *mut c_void) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_OPEN)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        crate::call_guest8(
            f,
            self.0 as u64,
            np as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn close(self) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_CLOSE)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        crate::call_guest8(
            f,
            self.0 as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn reopen(self, pv: &mut *mut u8) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_REOPEN)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        crate::call_guest8(
            f,
            self.0 as u64,
            (pv as *mut *mut u8) as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn map(self, create: bool, pv: &mut *mut u8) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_MAP)?;
        crate::call_guest8(
            f,
            self.0 as u64,
            create as u64,
            (pv as *mut *mut u8) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        Ok(())
    }

    unsafe fn unmap(self, flush: bool, pv: &mut *mut u8) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_UNMAP)?;
        crate::call_guest8(
            f,
            self.0 as u64,
            flush as u64,
            (pv as *mut *mut u8) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        Ok(())
    }

    unsafe fn flush(self) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_FLUSH)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        crate::call_guest8(
            f,
            self.0 as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn get_size(self) -> NtResult<usize> {
        let f = vtable_method(self.0, Self::SLOT_GET_SIZE)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        let size = crate::call_guest8(
            f,
            self.0 as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(size as usize)
        }
    }

    unsafe fn set_size(self, cb: u32, persistent: bool, pv: &mut *mut u8) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_SET_SIZE)?;
        let mut hr: NTSTATUS = STATUS_SUCCESS;
        crate::call_guest8(
            f,
            self.0 as u64,
            cb as u64,
            persistent as u64,
            (pv as *mut *mut u8) as u64,
            (&mut hr as *mut NTSTATUS) as u64,
            0,
            0,
            0,
        );
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn lock(self, exclusive: bool) -> NtResult<StreamLock> {
        let f = vtable_method(self.0, Self::SLOT_LOCK)?;
        let st = crate::call_guest8(f, self.0 as u64, exclusive as u64, 0, 0, 0, 0, 0, 0)
            as NTSTATUS;
        if st < 0 {
            Err(st)
        } else {
            Ok(StreamLock(self))
        }
    }

    unsafe fn unlock(self) {
        if let Ok(f) = vtable_method(self.0, Self::SLOT_UNLOCK) {
            let _ = crate::call_guest8(f, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }

    unsafe fn query_timestamps(self, non_simple: bool) -> NtResult<(FILETIME, FILETIME, FILETIME)> {
        let f = vtable_method(self.0, Self::SLOT_QUERY_TIMESTAMPS)?;
        let mut ts = STATPROPSETSTG {
            fmtid: Guid::ZERO,
            clsid: Guid::ZERO,
            grf_flags: 0,
            mtime: FILETIME::default(),
            ctime: FILETIME::default(),
            atime: FILETIME::default(),
            dw_os_version: 0,
        };
        crate::call_guest8(
            f,
            self.0 as u64,
            (&mut ts as *mut STATPROPSETSTG) as u64,
            non_simple as u64,
            0,
            0,
            0,
            0,
            0,
        );
        Ok((ts.mtime, ts.ctime, ts.atime))
    }

    unsafe fn is_writeable(self) -> NtResult<bool> {
        let f = vtable_method(self.0, Self::SLOT_IS_WRITEABLE)?;
        Ok(crate::call_guest8(f, self.0 as u64, 0, 0, 0, 0, 0, 0, 0) as u8 != 0)
    }

    unsafe fn is_modified(self) -> NtResult<bool> {
        let f = vtable_method(self.0, Self::SLOT_IS_MODIFIED)?;
        Ok(crate::call_guest8(f, self.0 as u64, 0, 0, 0, 0, 0, 0, 0) as u8 != 0)
    }

    unsafe fn set_modified(self) -> NtResult<()> {
        let f = vtable_method(self.0, Self::SLOT_SET_MODIFIED)?;
        crate::call_guest8(f, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
        Ok(())
    }

    unsafe fn write_bytes(self, pv: &mut *mut u8, bytes: &[u8]) -> NtResult<()> {
        if bytes.len() > CBMAXPROPSETSTREAM {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        self.set_size(bytes.len() as u32, true, pv)?;
        if !bytes.is_empty() {
            if pv.is_null() {
                self.map(true, pv)?;
            }
            span(*pv, bytes.len(), true)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), *pv, bytes.len());
        }
        self.set_modified()?;
        Ok(())
    }
}

struct StreamLock(MappedStream);

impl Drop for StreamLock {
    fn drop(&mut self) {
        unsafe {
            self.0.unlock();
        }
    }
}

// ---------------------------------------------------------------------------
// Codepage conversion & property name helpers
// ---------------------------------------------------------------------------

unsafe fn codepage_supported(cp: u16) -> bool {
    if cp == CP_WINUNICODE {
        return true;
    }
    if cp == 0 {
        return false;
    }
    let sample = b"a";
    let flags = if cp == CP_UTF8 { 8 } else { 0 };
    MultiByteToWideChar(cp as u32, flags, sample.as_ptr(), 1, null_mut(), 0) > 0
}

unsafe fn to_wide(cp: u32, bytes: &[u8]) -> NtResult<Vec<u16>> {
    if cp == CP_WINUNICODE as u32 {
        if bytes.len() % 2 != 0 {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        let mut out = zeros::<u16>(bytes.len() / 2)?;
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr().cast(), bytes.len());
        }
        return Ok(out);
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(bytes.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
    let flags = if cp == CP_UTF8 as u32 { 8 } else { 0 };
    let call = |out, cap| MultiByteToWideChar(cp, flags, bytes.as_ptr(), n, out, cap);
    let count = call(null_mut(), 0);
    if count <= 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut units = zeros::<u16>(count as usize)?;
    if call(units.as_mut_ptr(), count) != count {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(units)
}

unsafe fn from_wide(cp: u32, units: &[u16]) -> NtResult<Vec<u8>> {
    if cp == CP_WINUNICODE as u32 {
        let mut out = zeros::<u8>(product(units.len(), 2)?)?;
        if !units.is_empty() {
            std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), out.as_mut_ptr(), out.len());
        }
        return Ok(out);
    }
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let n = i32::try_from(units.len()).map_err(|_| STATUS_INVALID_PARAMETER)?;
    let flags = if cp == CP_UTF8 as u32 { 0x80 } else { 0 };
    let call =
        |out, cap| WideCharToMultiByte(cp, flags, units.as_ptr(), n, out, cap, null(), null_mut());
    let count = call(null_mut(), 0);
    if count <= 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = zeros::<u8>(count as usize)?;
    if call(bytes.as_mut_ptr(), count) != count {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(bytes)
}

unsafe fn read_prop_name(ptr: *const u16) -> NtResult<Vec<u16>> {
    if ptr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, CCH_MAXPROPNAME)
        .map_err(|_| STATUS_INVALID_PARAMETER)?;
    let len = raw.len() / 2;
    if len == 0 || len > CCH_MAXPROPNAME {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut units = zeros::<u16>(len)?;
    std::ptr::copy_nonoverlapping(raw.as_ptr(), units.as_mut_ptr().cast(), raw.len());
    Ok(units)
}

fn names_equal_ci(a: &[u16], b: &[u16]) -> bool {
    let sa = String::from_utf16_lossy(a);
    let sb = String::from_utf16_lossy(b);
    let mut ia = sa.chars().flat_map(|c| c.to_lowercase());
    let mut ib = sb.chars().flat_map(|c| c.to_lowercase());
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return true,
            (Some(ca), Some(cb)) if ca == cb => continue,
            _ => return false,
        }
    }
}

// ---------------------------------------------------------------------------
// SERIALIZEDPROPERTYVALUE codec (exception-free, MS-OLEPS v0)
// ---------------------------------------------------------------------------

fn scalar_width(t: u16) -> NtResult<usize> {
    match t {
        16 | 17 => Ok(1),
        2 | 18 | VT_BOOL => Ok(2),
        3 | 4 | 10 | 19 | 22 | 23 => Ok(4),
        5 | 6 | 7 | 20 | 21 | 64 => Ok(8),
        VT_CLSID => Ok(16),
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

fn check_fixed_payload(t: u16, bytes: &[u8]) -> NtResult<()> {
    if t == VT_BOOL
        && bytes
            .chunks_exact(2)
            .any(|b| b != [0, 0] && b != [255, 255])
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn encode_propvariant(
    value: *const u8,
    cp: u32,
    depth: usize,
) -> NtResult<Vec<u8>> {
    if depth > MAX_DEPTH {
        return Err(STATUS_INVALID_PARAMETER);
    }
    span(value, 24, false)?;
    let vt = value.cast::<u16>().read_unaligned();
    if vt & !(VT_VECTOR | 0x0FFF) != 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let vector = vt & VT_VECTOR != 0;
    let t = vt & !VT_VECTOR;
    if is_indirect_vt(t) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let field = value.add(8);
    let mut out = (vt as u32).to_le_bytes().to_vec();

    match t {
        VT_EMPTY | VT_NULL => {
            if vector {
                return Err(STATUS_INVALID_PARAMETER);
            }
            return Ok(out);
        }
        VT_DECIMAL => {
            if vector {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let scale = *value.add(2);
            let sign = *value.add(3);
            if scale > 28 || !matches!(sign, 0 | 128) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            append_bytes(&mut out, &[0, 0])?;
            append_bytes(&mut out, std::slice::from_raw_parts(value.add(2), 14))?;
            return Ok(out);
        }
        VT_BLOB | VT_BLOB_OBJECT => {
            if vector {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let len = field.cast::<u32>().read_unaligned() as usize;
            let data = value.add(16).cast::<*const u8>().read_unaligned();
            span(data, len, false)?;
            append_bytes(&mut out, &(len as u32).to_le_bytes())?;
            if len != 0 {
                append_bytes(&mut out, std::slice::from_raw_parts(data, len))?;
                pad4(&mut out)?;
            }
            return Ok(out);
        }
        VT_VARIANT if !vector => return Err(STATUS_INVALID_PARAMETER),
        22 | 23 if vector => return Err(STATUS_INVALID_PARAMETER),
        _ => {}
    }

    let (count, data) = if vector {
        let n = field.cast::<u32>().read_unaligned() as usize;
        append_bytes(&mut out, &(n as u32).to_le_bytes())?;
        (n, value.add(16).cast::<*const u8>().read_unaligned())
    } else if matches!(t, VT_CLSID | VT_CF) {
        (1, field.cast::<*const u8>().read_unaligned())
    } else {
        (1, field)
    };

    if count == 0 {
        return Ok(out);
    }

    match t {
        VT_CF => {
            span(data, product(count, 16)?, false)?;
            for i in 0..count {
                let clip = data.add(16 * i);
                let cb = clip.cast::<u32>().read_unaligned();
                let payload_len = cb.checked_sub(4).ok_or(STATUS_INVALID_PARAMETER)? as usize;
                let payload_ptr = clip.add(8).cast::<*const u8>().read_unaligned();
                span(payload_ptr, payload_len, false)?;
                append_bytes(&mut out, std::slice::from_raw_parts(clip, 8))?;
                if payload_len != 0 {
                    append_bytes(&mut out, std::slice::from_raw_parts(payload_ptr, payload_len))?;
                    pad4(&mut out)?;
                }
            }
        }
        VT_VARIANT => {
            span(data, product(count, 24)?, false)?;
            for i in 0..count {
                let nested = encode_propvariant(data.add(24 * i), cp, depth + 1)?;
                append_bytes(&mut out, &nested)?;
            }
        }
        VT_BSTR | VT_LPSTR | VT_LPWSTR => {
            span(data, product(count, 8)?, false)?;
            for i in 0..count {
                let ptr = data.add(8 * i).cast::<*const u8>().read_unaligned();
                if ptr.is_null() {
                    append_bytes(&mut out, &0u32.to_le_bytes())?;
                    continue;
                }
                let mut units = match t {
                    VT_BSTR => {
                        let prefix = ptr.wrapping_sub(4);
                        span(prefix, 4, false)?;
                        let byte_len = prefix.cast::<u32>().read_unaligned() as usize;
                        if byte_len % 2 != 0 {
                            return Err(STATUS_INVALID_PARAMETER);
                        }
                        span(ptr, byte_len, false)?;
                        to_wide(CP_WINUNICODE as u32, std::slice::from_raw_parts(ptr, byte_len))?
                    }
                    VT_LPSTR => {
                        let bytes = read_terminated_bytes::<1>(ptr as usize, MAX_LEN)
                            .map_err(|_| STATUS_INVALID_PARAMETER)?;
                        to_wide(GetACP(), &bytes)?
                    }
                    _ => {
                        let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_LEN / 2)
                            .map_err(|_| STATUS_INVALID_PARAMETER)?;
                        to_wide(CP_WINUNICODE as u32, &bytes)?
                    }
                };
                units.push(0);
                let target_cp = if t == VT_LPWSTR {
                    CP_WINUNICODE as u32
                } else {
                    cp
                };
                let encoded = from_wide(target_cp, &units)?;
                let wire_len = if t == VT_LPWSTR {
                    units.len() as u32
                } else {
                    encoded.len() as u32
                };
                append_bytes(&mut out, &wire_len.to_le_bytes())?;
                append_bytes(&mut out, &encoded)?;
                pad4(&mut out)?;
            }
        }
        _ => {
            let total = product(count, scalar_width(t)?)?;
            span(data, total, false)?;
            let slice = std::slice::from_raw_parts(data, total);
            check_fixed_payload(t, slice)?;
            append_bytes(&mut out, slice)?;
            pad4(&mut out)?;
        }
    }
    Ok(out)
}

unsafe fn encode_indirect_value(vt: u16, name: &[u16], cp: u32) -> NtResult<Vec<u8>> {
    let mut out = (vt as u32).to_le_bytes().to_vec();
    let mut with_nul = name.to_vec();
    with_nul.push(0);
    let encoded = from_wide(cp, &with_nul)?;
    append_bytes(&mut out, &(encoded.len() as u32).to_le_bytes())?;
    append_bytes(&mut out, &encoded)?;
    pad4(&mut out)?;
    Ok(out)
}

unsafe fn decode_indirect_name(bytes: &[u8], cp: u32) -> NtResult<(u16, Vec<u16>)> {
    if bytes.len() < 8 {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let vt_raw = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let vt = u16::try_from(vt_raw).map_err(|_| STATUS_INTERNAL_DB_CORRUPTION)?;
    if !is_indirect_vt(vt) {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let byte_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    if byte_len == 0 || 8 + byte_len > bytes.len() {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let mut units = to_wide(cp, &bytes[8..8 + byte_len])?;
    if units.pop() != Some(0) {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    Ok((vt, units))
}

// ---------------------------------------------------------------------------
// Native deserialization tree + atomic PMemoryAllocator publication
// ---------------------------------------------------------------------------

enum Field {
    Data(Node),
    Bstr(Vec<u16>),
}

#[derive(Default)]
struct Node {
    bytes: Vec<u8>,
    fields: Vec<(usize, Field)>,
}

impl Node {
    fn sized(n: usize) -> NtResult<Self> {
        Ok(Self {
            bytes: zeros(n)?,
            fields: Vec::new(),
        })
    }

    fn set(&mut self, offset: usize, data: &[u8]) {
        self.bytes[offset..offset + data.len()].copy_from_slice(data);
    }

    fn data(&mut self, offset: usize, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.fields.push((
                offset,
                Field::Data(Node {
                    bytes,
                    fields: Vec::new(),
                }),
            ));
        }
    }

    fn inline(&mut self, offset: usize, other: Node) {
        self.set(offset, &other.bytes);
        self.fields
            .extend(other.fields.into_iter().map(|(i, f)| (i + offset, f)));
    }
}

struct SliceReader<'a> {
    bytes: &'a [u8],
    offset: usize,
    cp: u32,
}

impl<'a> SliceReader<'a> {
    fn dword(&mut self) -> NtResult<u32> {
        if self.bytes.len().saturating_sub(self.offset) < 4 {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        let v = u32::from_le_bytes(
            self.bytes[self.offset..self.offset + 4]
                .try_into()
                .unwrap(),
        );
        self.offset += 4;
        Ok(v)
    }

    fn payload(&mut self, n: usize) -> NtResult<Vec<u8>> {
        let padded = n
            .checked_add(3)
            .map(|x| x & !3)
            .ok_or(STATUS_INTERNAL_DB_CORRUPTION)?;
        let avail = self.bytes.len().saturating_sub(self.offset);
        if n > avail {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        let mut out = zeros::<u8>(n)?;
        out.copy_from_slice(&self.bytes[self.offset..self.offset + n]);
        self.offset += padded.min(avail);
        Ok(out)
    }

    unsafe fn string(&mut self, t: u16, out: &mut Node, offset: usize) -> NtResult<()> {
        let n = self.dword()? as usize;
        if n == 0 {
            return Ok(());
        }
        let wide = t == VT_LPWSTR;
        let raw = self.payload(if wide { product(n, 2)? } else { n })?;
        let mut units = to_wide(if wide { CP_WINUNICODE as u32 } else { self.cp }, &raw)?;
        if units.pop() != Some(0) {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        if t == VT_BSTR {
            out.fields.push((offset, Field::Bstr(units)));
        } else {
            if units.contains(&0) {
                return Err(STATUS_INTERNAL_DB_CORRUPTION);
            }
            units.push(0);
            out.data(
                offset,
                from_wide(if wide { CP_WINUNICODE as u32 } else { GetACP() }, &units)?,
            );
        }
        Ok(())
    }

    unsafe fn value(&mut self, depth: usize) -> NtResult<(Node, bool)> {
        if depth > MAX_DEPTH {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        let vt = u16::try_from(self.dword()?).map_err(|_| STATUS_INTERNAL_DB_CORRUPTION)?;
        if vt & !(VT_VECTOR | 0x0FFF) != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let mut result = Node::sized(24)?;
        result.set(0, &vt.to_le_bytes());

        if is_indirect_vt(vt) {
            let n = self.dword()? as usize;
            if n == 0 {
                return Err(STATUS_INTERNAL_DB_CORRUPTION);
            }
            let raw = self.payload(n)?;
            let mut units = to_wide(self.cp, &raw)?;
            if units.pop() != Some(0) {
                return Err(STATUS_INTERNAL_DB_CORRUPTION);
            }
            units.push(0);
            let wide_bytes = from_wide(CP_WINUNICODE as u32, &units)?;
            result.data(8, wide_bytes);
            return Ok((result, true));
        }

        match vt {
            VT_EMPTY | VT_NULL => return Ok((result, false)),
            VT_DECIMAL => {
                let data = self.payload(16)?;
                if data[..2] != [0; 2] || data[2] > 28 || !matches!(data[3], 0 | 128) {
                    return Err(STATUS_INTERNAL_DB_CORRUPTION);
                }
                result.set(2, &data[2..]);
                return Ok((result, false));
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let size = self.dword()?;
                result.set(8, &size.to_le_bytes());
                result.data(16, self.payload(size as usize)?);
                return Ok((result, false));
            }
            VT_CLSID => {
                result.data(8, self.payload(16)?);
                return Ok((result, false));
            }
            VT_VARIANT => return Err(STATUS_INTERNAL_DB_CORRUPTION),
            _ => {}
        }

        let vector = vt & VT_VECTOR != 0;
        let t = vt & !VT_VECTOR;
        let count = if vector {
            let n = self.dword()?;
            result.set(8, &n.to_le_bytes());
            n as usize
        } else {
            1
        };

        match t {
            VT_LPSTR | VT_LPWSTR | VT_BSTR | VT_VARIANT | VT_CF => {
                let min_bytes = product(count, if t == VT_CF { 8 } else { 4 })?;
                if min_bytes > self.bytes.len().saturating_sub(self.offset) {
                    return Err(STATUS_INTERNAL_DB_CORRUPTION);
                }
                let stride = match t {
                    VT_VARIANT => 24,
                    VT_CF => 16,
                    _ => 8,
                };
                let mut data = Node::sized(product(count, stride)?)?;
                for i in 0..count {
                    let offset = i * stride;
                    match t {
                        VT_CF => {
                            let n = self.dword()?;
                            let payload_len = n.checked_sub(4).ok_or(STATUS_INTERNAL_DB_CORRUPTION)?;
                            data.set(offset, &n.to_le_bytes());
                            data.set(offset + 4, &self.dword()?.to_le_bytes());
                            data.data(offset + 8, self.payload(payload_len as usize)?);
                        }
                        VT_VARIANT => {
                            let (nested, is_ind) = self.value(depth + 1)?;
                            if is_ind {
                                return Err(STATUS_INTERNAL_DB_CORRUPTION);
                            }
                            data.inline(offset, nested);
                        }
                        _ => self.string(t, &mut data, offset)?,
                    }
                }
                if vector || t == VT_CF {
                    if count != 0 {
                        result
                            .fields
                            .push((if vector { 16 } else { 8 }, Field::Data(data)));
                    }
                } else {
                    result.inline(8, data);
                }
            }
            22 | 23 if vector => return Err(STATUS_INTERNAL_DB_CORRUPTION),
            _ => {
                let bytes = self.payload(product(scalar_width(t)?, count)?)?;
                check_fixed_payload(t, &bytes)?;
                if vector {
                    result.data(16, bytes);
                } else {
                    result.set(8, &bytes);
                }
            }
        }
        Ok((result, false))
    }
}

enum AllocEntry {
    Bytes(*mut u8, usize, Vec<u8>),
    Bstr(*mut u16),
}

struct AllocBatch {
    allocator: *mut c_void,
    pending: Vec<AllocEntry>,
    ranges: BTreeMap<usize, usize>,
    committed: bool,
}

impl Drop for AllocBatch {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            for entry in self.pending.drain(..).rev() {
                match entry {
                    AllocEntry::Bstr(p) => SysFreeString(p),
                    AllocEntry::Bytes(p, free, _) => {
                        crate::call_guest8(free, self.allocator as u64, p as u64, 0, 0, 0, 0, 0, 0);
                    }
                }
            }
        }
    }
}

impl AllocBatch {
    fn new(allocator: *mut c_void) -> Self {
        Self {
            allocator,
            pending: Vec::new(),
            ranges: BTreeMap::new(),
            committed: false,
        }
    }

    fn reserve_output_span(&mut self, ptr: *const u8, len: usize) -> NtResult<()> {
        if len == 0 {
            return Ok(());
        }
        let start = ptr as usize;
        let end = start.checked_add(len).ok_or(STATUS_INVALID_PARAMETER)?;
        if self
            .ranges
            .range(..end)
            .next_back()
            .is_some_and(|(_, &prior_end)| prior_end > start)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.ranges.insert(start, end);
        Ok(())
    }

    unsafe fn alloc_bytes(&mut self, data: Vec<u8>) -> NtResult<*mut u8> {
        if data.is_empty() {
            return Ok(null_mut());
        }
        self.pending
            .try_reserve(1)
            .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
        let alloc = vtable_method(self.allocator, 0)?;
        let free = vtable_method(self.allocator, 1)?;
        let p = crate::call_guest8(
            alloc,
            self.allocator as u64,
            data.len() as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as *mut u8;
        if p.is_null() {
            return Err(STATUS_INSUFFICIENT_RESOURCES);
        }
        let start = p as usize;
        let end = start
            .checked_add(data.len())
            .ok_or(STATUS_INVALID_PARAMETER)?;
        if self
            .ranges
            .range(..end)
            .next_back()
            .is_some_and(|(_, &prior_end)| prior_end > start)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.ranges.insert(start, end);
        self.pending.push(AllocEntry::Bytes(p, free, data));
        Ok(p)
    }

    unsafe fn alloc_wide_string(&mut self, units: &[u16]) -> NtResult<*mut u16> {
        let mut raw = zeros::<u8>(product(units.len() + 1, 2)?)?;
        if !units.is_empty() {
            std::ptr::copy_nonoverlapping(
                units.as_ptr().cast::<u8>(),
                raw.as_mut_ptr(),
                units.len() * 2,
            );
        }
        Ok(self.alloc_bytes(raw)?.cast())
    }

    unsafe fn materialize(&mut self, node: Node) -> NtResult<Vec<u8>> {
        let mut bytes = node.bytes;
        for (offset, field) in node.fields {
            self.pending
                .try_reserve(1)
                .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
            let ptr_val = match field {
                Field::Bstr(units) => {
                    let p = SysAllocStringLen(units.as_ptr(), units.len() as u32);
                    if p.is_null() {
                        return Err(STATUS_INSUFFICIENT_RESOURCES);
                    }
                    self.pending.push(AllocEntry::Bstr(p));
                    p as usize
                }
                Field::Data(child) => {
                    let child_bytes = self.materialize(child)?;
                    self.alloc_bytes(child_bytes)? as usize
                }
            };
            bytes[offset..offset + 8].copy_from_slice(&ptr_val.to_le_bytes());
        }
        Ok(bytes)
    }

    unsafe fn validate_and_write_allocs(&self) -> NtResult<()> {
        for entry in &self.pending {
            if let AllocEntry::Bytes(p, _, data) = entry {
                span(*p, data.len(), true)?;
            }
        }
        for entry in &self.pending {
            if let AllocEntry::Bytes(p, _, data) = entry {
                std::ptr::copy_nonoverlapping(data.as_ptr(), *p, data.len());
            }
        }
        Ok(())
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

// ---------------------------------------------------------------------------
// MS-OLEPS Property Set Stream parser & serializer
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SectionData {
    fmtid: Guid,
    codepage: u16,
    locale_id: Option<u32>,
    dictionary: BTreeMap<u32, Vec<u16>>,
    /// Regular user properties (PID in `2..0x80000000`) stored as exact
    /// MS-OLEPS `SERIALIZEDPROPERTYVALUE` byte packets.
    properties: BTreeMap<u32, Vec<u8>>,
}

impl SectionData {
    fn new(fmtid: Guid, codepage: u16, locale_id: Option<u32>) -> Self {
        Self {
            fmtid,
            codepage,
            locale_id,
            dictionary: BTreeMap::new(),
            properties: BTreeMap::new(),
        }
    }

    fn find_name_ci(&self, name: &[u16]) -> Option<u32> {
        self.dictionary
            .iter()
            .find_map(|(&pid, existing)| names_equal_ci(existing, name).then_some(pid))
    }

    fn allocate_pid(&self, first: u32) -> NtResult<u32> {
        let mut candidate = first.max(PID_FIRST_USABLE);
        while candidate < PID_MIN_READONLY {
            if !self.properties.contains_key(&candidate)
                && !self.dictionary.contains_key(&candidate)
            {
                return Ok(candidate);
            }
            candidate = candidate
                .checked_add(1)
                .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        }
        Err(STATUS_INSUFFICIENT_RESOURCES)
    }
}

#[derive(Clone)]
struct RawSection {
    fmtid: Guid,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct ParsedStream {
    os_version: u32,
    clsid: Guid,
    sections: Vec<RawSection>,
}

fn read_u16_le(b: &[u8], off: usize) -> NtResult<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(STATUS_INTERNAL_DB_CORRUPTION)
}

fn read_u32_le(b: &[u8], off: usize) -> NtResult<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or(STATUS_INTERNAL_DB_CORRUPTION)
}

fn read_guid_le(b: &[u8], off: usize) -> NtResult<Guid> {
    let slice: [u8; 16] = b
        .get(off..off + 16)
        .ok_or(STATUS_INTERNAL_DB_CORRUPTION)?
        .try_into()
        .unwrap();
    Ok(Guid::from_bytes(slice))
}

fn parse_stream_envelope(bytes: &[u8]) -> NtResult<ParsedStream> {
    if bytes.len() < HEADER_SIZE || bytes.len() > CBMAXPROPSETSTREAM {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let byte_order = read_u16_le(bytes, 0)?;
    let format = read_u16_le(bytes, 2)?;
    if byte_order != PROPSET_BYTEORDER || format > 1 {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let os_version = read_u32_le(bytes, 4)?;
    let clsid = read_guid_le(bytes, 8)?;
    let count = read_u32_le(bytes, 24)? as usize;
    if count == 0 || count > 2 {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let table_end = HEADER_SIZE
        .checked_add(count * FORMAT_OFFSET_SIZE)
        .ok_or(STATUS_INTERNAL_DB_CORRUPTION)?;
    if table_end > bytes.len() {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let mut sections = Vec::with_capacity(count);
    for i in 0..count {
        let entry_off = HEADER_SIZE + i * FORMAT_OFFSET_SIZE;
        let fmtid = read_guid_le(bytes, entry_off)?;
        let sec_off = read_u32_le(bytes, entry_off + 16)? as usize;
        if sec_off < table_end || sec_off % 4 != 0 || sec_off + 8 > bytes.len() {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        let cb_section = read_u32_le(bytes, sec_off)? as usize;
        let sec_end = sec_off
            .checked_add(cb_section)
            .ok_or(STATUS_INTERNAL_DB_CORRUPTION)?;
        if cb_section < 8 || sec_end > bytes.len() {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        sections.push(RawSection {
            fmtid,
            bytes: bytes[sec_off..sec_end].to_vec(),
        });
    }
    Ok(ParsedStream {
        os_version,
        clsid,
        sections,
    })
}

unsafe fn parse_section(fmtid: Guid, sec: &[u8]) -> NtResult<SectionData> {
    if sec.len() < 8 {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let cb_section = read_u32_le(sec, 0)? as usize;
    if cb_section != sec.len() {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }
    let count = read_u32_le(sec, 4)? as usize;
    let table_end = 8usize
        .checked_add(product(count, 8)?)
        .ok_or(STATUS_INTERNAL_DB_CORRUPTION)?;
    if table_end > sec.len() {
        return Err(STATUS_INTERNAL_DB_CORRUPTION);
    }

    let mut entries: Vec<(u32, usize)> = Vec::with_capacity(count);
    for i in 0..count {
        let pid = read_u32_le(sec, 8 + i * 8)?;
        let off = read_u32_le(sec, 12 + i * 8)? as usize;
        if off < table_end || off >= sec.len() || off % 4 != 0 {
            return Err(STATUS_INTERNAL_DB_CORRUPTION);
        }
        entries.push((pid, off));
    }

    // Sort offsets so we can bound each property's slice cleanly.
    let mut sorted_offsets: Vec<usize> = entries.iter().map(|&(_, o)| o).collect();
    sorted_offsets.sort_unstable();
    sorted_offsets.dedup();

    let slice_for = |off: usize| -> &[u8] {
        let pos = sorted_offsets.binary_search(&off).unwrap();
        let end = sorted_offsets.get(pos + 1).copied().unwrap_or(sec.len());
        &sec[off..end]
    };

    // Pass 1: find PID_CODEPAGE first (needed to decode PID_DICTIONARY).
    let mut codepage = GetACP() as u16;
    if codepage == 0 {
        codepage = CP_WINUNICODE;
    }
    for &(pid, off) in &entries {
        if pid == PID_CODEPAGE {
            let chunk = slice_for(off);
            if chunk.len() < 6 {
                return Err(STATUS_INTERNAL_DB_CORRUPTION);
            }
            let vt = read_u32_le(chunk, 0)?;
            if vt != VT_I2 as u32 {
                return Err(STATUS_INTERNAL_DB_CORRUPTION);
            }
            codepage = read_u16_le(chunk, 4)?;
        }
    }

    let mut data = SectionData::new(fmtid, codepage, None);

    // Pass 2: parse dictionary, locale, and user properties.
    for &(pid, off) in &entries {
        let chunk = slice_for(off);
        match pid {
            PID_CODEPAGE => {}
            PID_DICTIONARY => {
                if chunk.len() < 4 {
                    return Err(STATUS_INTERNAL_DB_CORRUPTION);
                }
                let dict_count = read_u32_le(chunk, 0)? as usize;
                let mut cur = 4usize;
                for _ in 0..dict_count {
                    if cur + 8 > chunk.len() {
                        return Err(STATUS_INTERNAL_DB_CORRUPTION);
                    }
                    let entry_pid = read_u32_le(chunk, cur)?;
                    let cch = read_u32_le(chunk, cur + 4)? as usize;
                    cur += 8;
                    if cch == 0 {
                        return Err(STATUS_INTERNAL_DB_CORRUPTION);
                    }
                    let byte_len = if codepage == CP_WINUNICODE {
                        product(cch, 2)?
                    } else {
                        cch
                    };
                    if cur + byte_len > chunk.len() {
                        return Err(STATUS_INTERNAL_DB_CORRUPTION);
                    }
                    let mut units = to_wide(codepage as u32, &chunk[cur..cur + byte_len])?;
                    if units.pop() != Some(0) || units.contains(&0) {
                        return Err(STATUS_INTERNAL_DB_CORRUPTION);
                    }
                    if is_valid_user_pid(entry_pid)
                        && !units.is_empty()
                        && units.len() <= CCH_MAXPROPNAME
                    {
                        data.dictionary.insert(entry_pid, units);
                    }
                    cur += byte_len;
                    if codepage == CP_WINUNICODE {
                        cur = (cur + 3) & !3;
                    }
                }
            }
            PID_LOCALE => {
                if chunk.len() < 8 || read_u32_le(chunk, 0)? != VT_UI4 as u32 {
                    return Err(STATUS_INTERNAL_DB_CORRUPTION);
                }
                data.locale_id = Some(read_u32_le(chunk, 4)?);
            }
            p if is_valid_user_pid(p) => {
                if chunk.len() < 4 {
                    return Err(STATUS_INTERNAL_DB_CORRUPTION);
                }
                data.properties.insert(p, chunk.to_vec());
            }
            _ => {}
        }
    }

    Ok(data)
}

unsafe fn serialize_section(sec: &SectionData) -> NtResult<Vec<u8>> {
    let mut items: Vec<(u32, Vec<u8>)> = Vec::new();

    if !sec.dictionary.is_empty() {
        let mut dict = (sec.dictionary.len() as u32).to_le_bytes().to_vec();
        for (&pid, name) in &sec.dictionary {
            let mut with_nul = name.clone();
            with_nul.push(0);
            let encoded = from_wide(sec.codepage as u32, &with_nul)?;
            let cch = if sec.codepage == CP_WINUNICODE {
                with_nul.len() as u32
            } else {
                encoded.len() as u32
            };
            append_bytes(&mut dict, &pid.to_le_bytes())?;
            append_bytes(&mut dict, &cch.to_le_bytes())?;
            append_bytes(&mut dict, &encoded)?;
            if sec.codepage == CP_WINUNICODE {
                pad4(&mut dict)?;
            }
        }
        pad4(&mut dict)?;
        items.push((PID_DICTIONARY, dict));
    }

    // PID_CODEPAGE (VT_I2)
    let mut cp_bytes = Vec::with_capacity(8);
    cp_bytes.extend_from_slice(&(VT_I2 as u32).to_le_bytes());
    cp_bytes.extend_from_slice(&sec.codepage.to_le_bytes());
    cp_bytes.extend_from_slice(&[0u8; 2]);
    items.push((PID_CODEPAGE, cp_bytes));

    if let Some(locale) = sec.locale_id {
        let mut loc_bytes = Vec::with_capacity(8);
        loc_bytes.extend_from_slice(&(VT_UI4 as u32).to_le_bytes());
        loc_bytes.extend_from_slice(&locale.to_le_bytes());
        items.push((PID_LOCALE, loc_bytes));
    }

    for (&pid, raw) in &sec.properties {
        let mut padded = raw.clone();
        pad4(&mut padded)?;
        items.push((pid, padded));
    }

    let table_size = 8 + items.len() * 8;
    let mut body_offset = table_size;
    let mut header = Vec::with_capacity(table_size);
    header.extend_from_slice(&0u32.to_le_bytes()); // cbSection placeholder
    header.extend_from_slice(&(items.len() as u32).to_le_bytes());

    let mut body = Vec::new();
    for (pid, data) in items {
        header.extend_from_slice(&pid.to_le_bytes());
        header.extend_from_slice(&(body_offset as u32).to_le_bytes());
        append_bytes(&mut body, &data)?;
        body_offset += data.len();
    }

    let total = header.len() + body.len();
    if total > CBMAXPROPSETSTREAM {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    header[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    append_bytes(&mut header, &body)?;
    Ok(header)
}

fn serialize_stream_envelope(
    os_version: u32,
    clsid: Guid,
    sections: &[RawSection],
) -> NtResult<Vec<u8>> {
    if sections.is_empty() || sections.len() > 2 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let table_end = HEADER_SIZE + sections.len() * FORMAT_OFFSET_SIZE;
    let mut out = Vec::with_capacity(table_end);
    append_bytes(&mut out, &PROPSET_BYTEORDER.to_le_bytes())?;
    append_bytes(&mut out, &0u16.to_le_bytes())?;
    append_bytes(&mut out, &os_version.to_le_bytes())?;
    append_bytes(&mut out, &clsid.to_bytes())?;
    append_bytes(&mut out, &(sections.len() as u32).to_le_bytes())?;

    let mut cur_offset = table_end;
    for sec in sections {
        append_bytes(&mut out, &sec.fmtid.to_bytes())?;
        append_bytes(&mut out, &(cur_offset as u32).to_le_bytes())?;
        cur_offset = cur_offset
            .checked_add(sec.bytes.len())
            .ok_or(STATUS_BUFFER_OVERFLOW)?;
    }
    for sec in sections {
        append_bytes(&mut out, &sec.bytes)?;
    }
    if out.len() > CBMAXPROPSETSTREAM {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Property set state & opaque handle table
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PropertySetState {
    ms: MappedStream,
    ma: usize,
    mapped_ptr: usize,
    writeable: bool,
    non_simple: bool,
    dirty: bool,
    os_version: u32,
    clsid: Guid,
    section: SectionData,
    /// Optional sibling section when `FMTID_DocSummaryInformation` (section 0)
    /// and `FMTID_UserDefinedProperties` (section 1) share one stream.
    sibling_before: Option<RawSection>,
    sibling_after: Option<RawSection>,
}

impl PropertySetState {
    unsafe fn serialize_full(&self) -> NtResult<Vec<u8>> {
        let active = RawSection {
            fmtid: self.section.fmtid,
            bytes: serialize_section(&self.section)?,
        };
        let mut all = Vec::with_capacity(2);
        if let Some(ref before) = self.sibling_before {
            all.push(before.clone());
        }
        all.push(active);
        if let Some(ref after) = self.sibling_after {
            all.push(after.clone());
        }
        serialize_stream_envelope(self.os_version, self.clsid, &all)
    }

    fn ma_ptr(&self) -> *mut c_void {
        self.ma as *mut c_void
    }

    fn mapped_mut_ptr(&self) -> *mut u8 {
        self.mapped_ptr as *mut u8
    }

    fn set_mapped_ptr(&mut self, p: *mut u8) {
        self.mapped_ptr = p as usize;
    }
}

struct HandleSlot {
    busy: bool,
    state: Option<PropertySetState>,
}

struct HandleTable {
    next_id: usize,
    slots: HashMap<usize, HandleSlot>,
}

impl HandleTable {
    fn new() -> Self {
        Self {
            next_id: 0x5053_0001,
            slots: HashMap::new(),
        }
    }

    fn reserve_id(&mut self) -> usize {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            if self.next_id < 0x5053_0001 {
                self.next_id = 0x5053_0001;
            }
            if !self.slots.contains_key(&id) {
                self.slots.insert(
                    id,
                    HandleSlot {
                        busy: true,
                        state: None,
                    },
                );
                return id;
            }
        }
    }
}

static HANDLES: LazyLock<Mutex<HandleTable>> = LazyLock::new(|| Mutex::new(HandleTable::new()));

/// Checks out a clone of a handle's state while marking it `busy` so no lock
/// is ever held across guest callbacks and re-entrant calls fail cleanly.
/// If dropped without `commit`, the original state is preserved untouched.
struct HandleCheckout {
    id: usize,
    state: Option<PropertySetState>,
    committed: bool,
}

impl HandleCheckout {
    fn acquire(np: *mut c_void) -> NtResult<Self> {
        let id = np as usize;
        if id == 0 {
            return Err(STATUS_INVALID_HANDLE);
        }
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        let slot = table.slots.get_mut(&id).ok_or(STATUS_INVALID_HANDLE)?;
        if slot.busy {
            return Err(STATUS_INVALID_HANDLE);
        }
        let state = slot.state.clone().ok_or(STATUS_INVALID_HANDLE)?;
        slot.busy = true;
        Ok(Self {
            id,
            state: Some(state),
            committed: false,
        })
    }

    fn state(&self) -> &PropertySetState {
        self.state.as_ref().unwrap()
    }

    fn state_mut(&mut self) -> &mut PropertySetState {
        self.state.as_mut().unwrap()
    }

    fn commit(mut self) {
        let state = self.state.take().unwrap();
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = table.slots.get_mut(&self.id) {
            slot.state = Some(state);
            slot.busy = false;
        }
        self.committed = true;
    }
}

impl Drop for HandleCheckout {
    fn drop(&mut self) {
        if !self.committed {
            let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = table.slots.get_mut(&self.id) {
                slot.busy = false;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Indirect property list helper (`PropFreeHeap` / `RtlFreeHeap` single block)
// ---------------------------------------------------------------------------

unsafe fn alloc_indirect_list(items: &[(u32, Option<Vec<u16>>)]) -> NtResult<*mut INDIRECTPROPERTY> {
    if items.is_empty() {
        return Ok(null_mut());
    }
    let array_bytes = product(items.len() + 1, size_of::<INDIRECTPROPERTY>())?;
    let mut string_bytes = 0usize;
    for (_, name) in items {
        if let Some(units) = name {
            string_bytes = string_bytes
                .checked_add(product(units.len() + 1, 2)?)
                .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
        }
    }
    let total = array_bytes
        .checked_add(string_bytes)
        .ok_or(STATUS_INSUFFICIENT_RESOURCES)?;
    let raw = RtlAllocateHeap(process_heap(), 0, total) as *mut u8;
    if raw.is_null() {
        return Err(STATUS_NO_MEMORY);
    }
    let table = raw.cast::<INDIRECTPROPERTY>();
    let mut str_cursor = raw.add(array_bytes);
    for (idx, (prop_index, name)) in items.iter().enumerate() {
        let name_ptr = if let Some(units) = name {
            let dest = str_cursor.cast::<u16>();
            for (j, &u) in units.iter().enumerate() {
                dest.add(j).write_unaligned(u);
            }
            dest.add(units.len()).write_unaligned(0);
            str_cursor = str_cursor.add((units.len() + 1) * 2);
            dest
        } else {
            null_mut()
        };
        table.add(idx).write_unaligned(INDIRECTPROPERTY {
            index: *prop_index,
            _pad0: 0,
            posz_name: name_ptr,
        });
    }
    table.add(items.len()).write_unaligned(INDIRECTPROPERTY {
        index: MAXULONG,
        _pad0: 0,
        posz_name: null_mut(),
    });
    Ok(table)
}

// ---------------------------------------------------------------------------
// Exported NT 4.0 Property Set APIs (`propapi.h`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RtlCreatePropertySet(
    ms: *mut c_void,
    flags: u16,
    pguid: *const Guid,
    pclsid: *const Guid,
    ma: *mut c_void,
    locale_id: u32,
    p_os_version: *mut u32,
    p_code_page: *mut u16,
    pnp: *mut *mut c_void,
) -> NTSTATUS {
    if span(pnp.cast(), 8, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    pnp.write_unaligned(null_mut());

    let mode = flags & CREATEPROP_MODEMASK;
    let non_simple = (flags & CREATEPROP_NONSIMPLE) != 0;
    if (flags & !CREATEPROP_VALID_MASK) != 0 || mode > CREATEPROP_DELETE {
        return STATUS_INVALID_PARAMETER;
    }
    if ms.is_null() || ma.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if mode != CREATEPROP_DELETE && span(p_code_page.cast(), 2, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if !p_os_version.is_null() && span(p_os_version.cast(), 4, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    let req_guid = if pguid.is_null() {
        None
    } else {
        if span(pguid.cast(), 16, false).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        Some(pguid.read_unaligned())
    };
    let req_clsid = if pclsid.is_null() {
        None
    } else {
        if span(pclsid.cast(), 16, false).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        Some(pclsid.read_unaligned())
    };
    if matches!(mode, CREATEPROP_CREATE | CREATEPROP_CREATEIF) && req_guid.is_none() {
        return STATUS_INVALID_PARAMETER;
    }

    let stream = MappedStream(ms);
    if stream.preflight_required().is_err()
        || vtable_method(ma, 0).is_err()
        || vtable_method(ma, 1).is_err()
    {
        return STATUS_INVALID_PARAMETER;
    }

    let requested_cp = if mode != CREATEPROP_DELETE {
        p_code_page.read_unaligned()
    } else {
        0
    };
    if matches!(mode, CREATEPROP_CREATE | CREATEPROP_CREATEIF)
        && requested_cp != 0
        && !codepage_supported(requested_cp)
    {
        return STATUS_INVALID_PARAMETER;
    }

    let handle_id = {
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        table.reserve_id()
    };

    let cleanup_reserved = |id: usize| {
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        table.slots.remove(&id);
    };

    let want_write = mode != CREATEPROP_READ;
    let _lock = match stream.lock(want_write) {
        Ok(l) => l,
        Err(st) => {
            cleanup_reserved(handle_id);
            return st;
        }
    };

    if let Err(st) = stream.open(handle_id as *mut c_void) {
        cleanup_reserved(handle_id);
        return st;
    }

    let close_and_fail = |pv: &mut *mut u8, st: NTSTATUS| -> NTSTATUS {
        if !pv.is_null() {
            let _ = stream.unmap(false, pv);
        }
        let _ = stream.close();
        cleanup_reserved(handle_id);
        st
    };

    let stream_writeable = match stream.is_writeable() {
        Ok(w) => w,
        Err(st) => {
            let mut pv = null_mut();
            return close_and_fail(&mut pv, st);
        }
    };
    if want_write && !stream_writeable {
        let mut pv = null_mut();
        return close_and_fail(&mut pv, STATUS_ACCESS_DENIED);
    }

    let mut pv: *mut u8 = null_mut();
    if let Err(st) = stream.reopen(&mut pv) {
        return close_and_fail(&mut pv, st);
    }
    let is_create_mode = matches!(mode, CREATEPROP_CREATE | CREATEPROP_CREATEIF);
    if pv.is_null() {
        if let Err(st) = stream.map(is_create_mode, &mut pv) {
            return close_and_fail(&mut pv, st);
        }
    }

    let existing_size = match stream.get_size() {
        Ok(sz) => sz,
        Err(st) => return close_and_fail(&mut pv, st),
    };
    if existing_size > CBMAXPROPSETSTREAM {
        return close_and_fail(&mut pv, STATUS_INTERNAL_DB_CORRUPTION);
    }
    let existing_bytes = if existing_size > 0 {
        if span(pv, existing_size, false).is_err() {
            return close_and_fail(&mut pv, STATUS_INVALID_PARAMETER);
        }
        std::slice::from_raw_parts(pv, existing_size).to_vec()
    } else {
        Vec::new()
    };

    if mode == CREATEPROP_DELETE {
        if existing_bytes.is_empty() {
            return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND);
        }
        let parsed = match parse_stream_envelope(&existing_bytes) {
            Ok(p) => p,
            Err(st) => return close_and_fail(&mut pv, st),
        };
        if req_guid == Some(FMTID_UserDefinedProperties) {
            if parsed.sections.len() == 2
                && parsed.sections[0].fmtid == FMTID_DocSummaryInformation
                && parsed.sections[1].fmtid == FMTID_UserDefinedProperties
            {
                let remaining = match serialize_stream_envelope(
                    parsed.os_version,
                    parsed.clsid,
                    &parsed.sections[0..1],
                ) {
                    Ok(b) => b,
                    Err(st) => return close_and_fail(&mut pv, st),
                };
                if let Err(st) = stream.write_bytes(&mut pv, &remaining) {
                    return close_and_fail(&mut pv, st);
                }
                if let Err(st) = stream.flush() {
                    return close_and_fail(&mut pv, st);
                }
                let _ = stream.unmap(false, &mut pv);
                let _ = stream.close();
                cleanup_reserved(handle_id);
                return STATUS_SUCCESS;
            }
            return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND);
        }
        if let Some(target) = req_guid {
            if !parsed.sections.iter().any(|s| s.fmtid == target) {
                return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND);
            }
        }
        if let Err(st) = stream.write_bytes(&mut pv, &[]) {
            return close_and_fail(&mut pv, st);
        }
        if let Err(st) = stream.flush() {
            return close_and_fail(&mut pv, st);
        }
        let _ = stream.unmap(false, &mut pv);
        let _ = stream.close();
        cleanup_reserved(handle_id);
        return STATUS_SUCCESS;
    }

    let create_codepage = if requested_cp == 0 {
        CP_WINUNICODE
    } else {
        requested_cp
    };
    let create_locale = (locale_id != 0).then_some(locale_id);

    let state = match mode {
        CREATEPROP_READ | CREATEPROP_WRITE => {
            if existing_bytes.is_empty() {
                return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND);
            }
            let parsed = match parse_stream_envelope(&existing_bytes) {
                Ok(p) => p,
                Err(st) => return close_and_fail(&mut pv, st),
            };
            let idx = match req_guid {
                Some(target) => match parsed.sections.iter().position(|s| s.fmtid == target) {
                    Some(i) => i,
                    None => return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND),
                },
                None => 0,
            };
            let sec = match parse_section(parsed.sections[idx].fmtid, &parsed.sections[idx].bytes) {
                Ok(s) => s,
                Err(st) => return close_and_fail(&mut pv, st),
            };
            let sibling_before = (idx > 0).then(|| parsed.sections[0].clone());
            let sibling_after =
                (idx + 1 < parsed.sections.len()).then(|| parsed.sections[idx + 1].clone());
            PropertySetState {
                ms: stream,
                ma: ma as usize,
                mapped_ptr: pv as usize,
                writeable: mode == CREATEPROP_WRITE,
                non_simple,
                dirty: false,
                os_version: parsed.os_version,
                clsid: parsed.clsid,
                section: sec,
                sibling_before,
                sibling_after,
            }
        }
        CREATEPROP_CREATE => {
            let target = req_guid.unwrap();
            let mut sibling_before = None;
            let mut clsid = req_clsid.unwrap_or(Guid::ZERO);
            let mut os_version = OSKIND_WIN32_NT4;
            if target == FMTID_UserDefinedProperties && !existing_bytes.is_empty() {
                if let Ok(parsed) = parse_stream_envelope(&existing_bytes) {
                    if parsed.sections[0].fmtid == FMTID_DocSummaryInformation {
                        sibling_before = Some(parsed.sections[0].clone());
                        clsid = req_clsid.unwrap_or(parsed.clsid);
                        os_version = parsed.os_version;
                    }
                }
            }
            let mut state = PropertySetState {
                ms: stream,
                ma: ma as usize,
                mapped_ptr: pv as usize,
                writeable: true,
                non_simple,
                dirty: true,
                os_version,
                clsid,
                section: SectionData::new(target, create_codepage, create_locale),
                sibling_before,
                sibling_after: None,
            };
            let serialized = match state.serialize_full() {
                Ok(b) => b,
                Err(st) => return close_and_fail(&mut pv, st),
            };
            if let Err(st) = stream.write_bytes(&mut pv, &serialized) {
                return close_and_fail(&mut pv, st);
            }
            state.set_mapped_ptr(pv);
            state
        }
        CREATEPROP_CREATEIF => {
            let target = req_guid.unwrap();
            if !existing_bytes.is_empty() {
                let parsed = match parse_stream_envelope(&existing_bytes) {
                    Ok(p) => p,
                    Err(st) => return close_and_fail(&mut pv, st),
                };
                if let Some(idx) = parsed.sections.iter().position(|s| s.fmtid == target) {
                    let sec = match parse_section(
                        parsed.sections[idx].fmtid,
                        &parsed.sections[idx].bytes,
                    ) {
                        Ok(s) => s,
                        Err(st) => return close_and_fail(&mut pv, st),
                    };
                    let sibling_before = (idx > 0).then(|| parsed.sections[0].clone());
                    let sibling_after =
                        (idx + 1 < parsed.sections.len()).then(|| parsed.sections[idx + 1].clone());
                    PropertySetState {
                        ms: stream,
                        ma: ma as usize,
                        mapped_ptr: pv as usize,
                        writeable: true,
                        non_simple,
                        dirty: false,
                        os_version: parsed.os_version,
                        clsid: parsed.clsid,
                        section: sec,
                        sibling_before,
                        sibling_after,
                    }
                } else if target == FMTID_UserDefinedProperties
                    && parsed.sections[0].fmtid == FMTID_DocSummaryInformation
                {
                    let mut state = PropertySetState {
                        ms: stream,
                        ma: ma as usize,
                        mapped_ptr: pv as usize,
                        writeable: true,
                        non_simple,
                        dirty: true,
                        os_version: parsed.os_version,
                        clsid: req_clsid.unwrap_or(parsed.clsid),
                        section: SectionData::new(target, create_codepage, create_locale),
                        sibling_before: Some(parsed.sections[0].clone()),
                        sibling_after: None,
                    };
                    let serialized = match state.serialize_full() {
                        Ok(b) => b,
                        Err(st) => return close_and_fail(&mut pv, st),
                    };
                    if let Err(st) = stream.write_bytes(&mut pv, &serialized) {
                        return close_and_fail(&mut pv, st);
                    }
                    state.set_mapped_ptr(pv);
                    state
                } else {
                    return close_and_fail(&mut pv, STATUS_PROPSET_NOT_FOUND);
                }
            } else {
                let mut state = PropertySetState {
                    ms: stream,
                    ma: ma as usize,
                    mapped_ptr: pv as usize,
                    writeable: true,
                    non_simple,
                    dirty: true,
                    os_version: OSKIND_WIN32_NT4,
                    clsid: req_clsid.unwrap_or(Guid::ZERO),
                    section: SectionData::new(target, create_codepage, create_locale),
                    sibling_before: None,
                    sibling_after: None,
                };
                let serialized = match state.serialize_full() {
                    Ok(b) => b,
                    Err(st) => return close_and_fail(&mut pv, st),
                };
                if let Err(st) = stream.write_bytes(&mut pv, &serialized) {
                    return close_and_fail(&mut pv, st);
                }
                state.set_mapped_ptr(pv);
                state
            }
        }
        _ => unreachable!(),
    };

    if span(p_code_page.cast(), 2, true).is_err() || span(pnp.cast(), 8, true).is_err() {
        return close_and_fail(&mut pv, STATUS_INVALID_PARAMETER);
    }
    if !p_os_version.is_null() && span(p_os_version.cast(), 4, true).is_err() {
        return close_and_fail(&mut pv, STATUS_INVALID_PARAMETER);
    }

    p_code_page.write_unaligned(state.section.codepage);
    if !p_os_version.is_null() {
        p_os_version.write_unaligned(state.os_version);
    }
    pnp.write_unaligned(handle_id as *mut c_void);

    {
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = table.slots.get_mut(&handle_id) {
            slot.state = Some(state);
            slot.busy = false;
        }
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlClosePropertySet(np: *mut c_void) -> NTSTATUS {
    let id = np as usize;
    if id == 0 {
        return STATUS_INVALID_HANDLE;
    }
    let state = {
        let mut table = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
        match table.slots.get(&id) {
            Some(slot) if !slot.busy && slot.state.is_some() => {}
            _ => return STATUS_INVALID_HANDLE,
        }
        table.slots.remove(&id).unwrap().state.unwrap()
    };

    let _lock = state.ms.lock(false).ok();
    let mut pv = state.mapped_mut_ptr();
    if !pv.is_null() {
        let _ = state.ms.unmap(false, &mut pv);
    }
    match state.ms.close() {
        Ok(()) => STATUS_SUCCESS,
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn RtlFlushPropertySet(np: *mut c_void) -> NTSTATUS {
    let mut checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };

    let ms = checkout.state().ms;
    let _lock = match ms.lock(true) {
        Ok(l) => l,
        Err(st) => return st,
    };

    let need_write = checkout.state().dirty;
    let stream_modified = match ms.is_modified() {
        Ok(m) => m,
        Err(st) => return st,
    };

    if need_write {
        if !checkout.state().writeable {
            return STATUS_ACCESS_DENIED;
        }
        let serialized = match checkout.state().serialize_full() {
            Ok(b) => b,
            Err(st) => return st,
        };
        let mut pv = checkout.state().mapped_mut_ptr();
        if let Err(st) = ms.write_bytes(&mut pv, &serialized) {
            return st;
        }
        checkout.state_mut().set_mapped_ptr(pv);
    }

    if need_write || stream_modified {
        if let Err(st) = ms.flush() {
            return st;
        }
    }

    checkout.state_mut().dirty = false;
    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryPropertySet(
    np: *mut c_void,
    pspss: *mut STATPROPSETSTG,
) -> NTSTATUS {
    if span(pspss.cast(), size_of::<STATPROPSETSTG>(), true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    let checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };

    let ms = checkout.state().ms;
    let non_simple = checkout.state().non_simple;
    let (mtime, ctime, atime) = {
        let _lock = match ms.lock(false) {
            Ok(l) => l,
            Err(st) => return st,
        };
        match ms.query_timestamps(non_simple) {
            Ok(t) => t,
            Err(st) => return st,
        }
    };

    if span(pspss.cast(), size_of::<STATPROPSETSTG>(), true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut grf_flags = 0u32;
    if non_simple {
        grf_flags |= PROPSETFLAG_NONSIMPLE;
    }
    if checkout.state().section.codepage != CP_WINUNICODE {
        grf_flags |= PROPSETFLAG_ANSI;
    }

    let out = STATPROPSETSTG {
        fmtid: checkout.state().section.fmtid,
        clsid: checkout.state().clsid,
        grf_flags,
        mtime,
        ctime,
        atime,
        dw_os_version: checkout.state().os_version,
    };
    pspss.write_unaligned(out);
    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlSetPropertySetClassId(
    np: *mut c_void,
    pclsid: *const Guid,
) -> NTSTATUS {
    if span(pclsid.cast(), 16, false).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    let new_clsid = pclsid.read_unaligned();
    let mut checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };
    if !checkout.state().writeable {
        return STATUS_ACCESS_DENIED;
    }

    checkout.state_mut().clsid = new_clsid;
    checkout.state_mut().dirty = true;
    let serialized = match checkout.state().serialize_full() {
        Ok(b) => b,
        Err(st) => return st,
    };

    let ms = checkout.state().ms;
    let _lock = match ms.lock(true) {
        Ok(l) => l,
        Err(st) => return st,
    };
    let mut pv = checkout.state().mapped_mut_ptr();
    if let Err(st) = ms.write_bytes(&mut pv, &serialized) {
        return st;
    }
    checkout.state_mut().set_mapped_ptr(pv);
    checkout.commit();
    STATUS_SUCCESS
}

enum ParsedSpec {
    Id(u32),
    Name(Vec<u16>),
}

unsafe fn read_specs(cprop: u32, aprs: *const PROPSPEC) -> NtResult<Vec<ParsedSpec>> {
    let n = cprop as usize;
    span(aprs.cast(), product(n, size_of::<PROPSPEC>())?, false)?;
    let mut out = Vec::new();
    out.try_reserve_exact(n)
        .map_err(|_| STATUS_INSUFFICIENT_RESOURCES)?;
    for i in 0..n {
        let spec = aprs.add(i).read_unaligned();
        match spec.ul_kind {
            PRSPEC_PROPID => out.push(ParsedSpec::Id(spec.union_val as u32)),
            PRSPEC_LPWSTR => {
                let name = read_prop_name(spec.union_val as *const u16)?;
                out.push(ParsedSpec::Name(name));
            }
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn RtlSetProperties(
    np: *mut c_void,
    cprop: u32,
    pid_name_first: u32,
    aprs: *const PROPSPEC,
    apid: *mut u32,
    ppip: *mut *mut INDIRECTPROPERTY,
    avar: *const u8,
) -> NTSTATUS {
    if !ppip.is_null() {
        if span(ppip.cast(), 8, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        ppip.write_unaligned(null_mut());
    }
    let mut checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };
    if !checkout.state().writeable {
        return STATUS_ACCESS_DENIED;
    }

    let n = cprop as usize;
    if n == 0 {
        checkout.commit();
        return STATUS_SUCCESS;
    }

    let specs = match read_specs(cprop, aprs) {
        Ok(s) => s,
        Err(st) => return st,
    };
    if !apid.is_null() {
        let bytes = match product(n, 4) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(apid.cast(), bytes, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }
    if !avar.is_null() {
        let bytes = match product(n, 24) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(avar, bytes, false).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let cp = checkout.state().section.codepage as u32;
    let non_simple = checkout.state().non_simple;
    let mut out_pids = match zeros::<u32>(n) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let mut indirects: Vec<(u32, Option<Vec<u16>>)> = Vec::new();

    for (i, spec) in specs.into_iter().enumerate() {
        let deleting = if avar.is_null() {
            true
        } else {
            let vt = avar.add(i * 24).cast::<u16>().read_unaligned();
            vt == VT_EMPTY
        };

        let pid = match spec {
            ParsedSpec::Id(id) => {
                if !is_valid_user_pid(id) {
                    return STATUS_INVALID_PARAMETER;
                }
                id
            }
            ParsedSpec::Name(name) => {
                if let Some(existing) = checkout.state().section.find_name_ci(&name) {
                    existing
                } else if deleting {
                    out_pids[i] = PID_ILLEGAL;
                    continue;
                } else {
                    let allocated = match checkout.state().section.allocate_pid(pid_name_first) {
                        Ok(id) => id,
                        Err(st) => return st,
                    };
                    checkout
                        .state_mut()
                        .section
                        .dictionary
                        .insert(allocated, name);
                    allocated
                }
            }
        };
        out_pids[i] = pid;

        let old_indirect_name = checkout
            .state()
            .section
            .properties
            .get(&pid)
            .and_then(|raw| decode_indirect_name(raw, cp).ok().map(|(_, name)| name));

        if deleting {
            checkout.state_mut().section.properties.remove(&pid);
            if let Some(old_name) = old_indirect_name {
                indirects.push((i as u32, Some(old_name)));
            }
            continue;
        }

        let var_ptr = avar.add(i * 24);
        let vt = var_ptr.cast::<u16>().read_unaligned();
        if is_indirect_vt(vt) {
            if !non_simple {
                return STATUS_INVALID_PARAMETER;
            }
            let generated: Vec<u16> = format!("prop{pid}").encode_utf16().collect();
            let encoded = match encode_indirect_value(vt, &generated, cp) {
                Ok(b) => b,
                Err(st) => return st,
            };
            checkout
                .state_mut()
                .section
                .properties
                .insert(pid, encoded);
            indirects.push((i as u32, old_indirect_name));
        } else {
            let encoded = match encode_propvariant(var_ptr, cp, 0) {
                Ok(b) => b,
                Err(st) => return st,
            };
            checkout
                .state_mut()
                .section
                .properties
                .insert(pid, encoded);
            if let Some(old_name) = old_indirect_name {
                indirects.push((i as u32, Some(old_name)));
            }
        }
    }

    checkout.state_mut().dirty = true;
    let serialized = match checkout.state().serialize_full() {
        Ok(b) => b,
        Err(st) => return st,
    };

    let indirect_ptr = if !ppip.is_null() {
        match alloc_indirect_list(&indirects) {
            Ok(p) => p,
            Err(st) => return st,
        }
    } else {
        null_mut()
    };

    let ms = checkout.state().ms;
    let write_res = (|| -> NtResult<()> {
        let _lock = ms.lock(true)?;
        let mut pv = checkout.state().mapped_mut_ptr();
        ms.write_bytes(&mut pv, &serialized)?;
        checkout.state_mut().set_mapped_ptr(pv);
        Ok(())
    })();
    if let Err(st) = write_res {
        if !indirect_ptr.is_null() {
            RtlFreeHeap(process_heap(), 0, indirect_ptr.cast());
        }
        return st;
    }

    if !apid.is_null() {
        if span(apid.cast(), n * 4, true).is_err() {
            if !indirect_ptr.is_null() {
                RtlFreeHeap(process_heap(), 0, indirect_ptr.cast());
            }
            return STATUS_INVALID_PARAMETER;
        }
        for (i, &pid) in out_pids.iter().enumerate() {
            apid.add(i).write_unaligned(pid);
        }
    }
    if !ppip.is_null() {
        if span(ppip.cast(), 8, true).is_err() {
            if !indirect_ptr.is_null() {
                RtlFreeHeap(process_heap(), 0, indirect_ptr.cast());
            }
            return STATUS_INVALID_PARAMETER;
        }
        ppip.write_unaligned(indirect_ptr);
    }

    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryProperties(
    np: *mut c_void,
    cprop: u32,
    aprs: *const PROPSPEC,
    apid: *mut u32,
    ppip: *mut *mut INDIRECTPROPERTY,
    avar: *mut u8,
    pcprop_found: *mut u32,
) -> NTSTATUS {
    if span(pcprop_found.cast(), 4, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    pcprop_found.write_unaligned(0);
    if !ppip.is_null() {
        if span(ppip.cast(), 8, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
        ppip.write_unaligned(null_mut());
    }

    let checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };

    let n = cprop as usize;
    if n == 0 {
        checkout.commit();
        return STATUS_SUCCESS;
    }

    let var_bytes = match product(n, 24) {
        Ok(b) => b,
        Err(st) => return st,
    };
    if span(avar, var_bytes, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if !apid.is_null() {
        let id_bytes = match product(n, 4) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(apid.cast(), id_bytes, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let specs = match read_specs(cprop, aprs) {
        Ok(s) => s,
        Err(st) => return st,
    };

    let cp = checkout.state().section.codepage as u32;
    let mut out_pids = match zeros::<u32>(n) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let mut nodes: Vec<Option<Node>> = Vec::with_capacity(n);
    let mut indirects: Vec<(u32, Option<Vec<u16>>)> = Vec::new();
    let mut found = 0u32;

    for (i, spec) in specs.into_iter().enumerate() {
        let pid = match spec {
            ParsedSpec::Id(id) => {
                if id == PID_ILLEGAL {
                    return STATUS_INVALID_PARAMETER;
                }
                id
            }
            ParsedSpec::Name(name) => checkout
                .state()
                .section
                .find_name_ci(&name)
                .unwrap_or(PID_ILLEGAL),
        };
        out_pids[i] = pid;

        match pid {
            PID_ILLEGAL | PID_DICTIONARY => {
                nodes.push(None);
            }
            PID_CODEPAGE => {
                let mut node = match Node::sized(24) {
                    Ok(v) => v,
                    Err(st) => return st,
                };
                node.set(0, &VT_I2.to_le_bytes());
                node.set(8, &checkout.state().section.codepage.to_le_bytes());
                nodes.push(Some(node));
                found += 1;
            }
            PID_LOCALE => {
                if let Some(locale) = checkout.state().section.locale_id {
                    let mut node = match Node::sized(24) {
                        Ok(v) => v,
                        Err(st) => return st,
                    };
                    node.set(0, &VT_UI4.to_le_bytes());
                    node.set(8, &locale.to_le_bytes());
                    nodes.push(Some(node));
                    found += 1;
                } else {
                    nodes.push(None);
                }
            }
            p => {
                if let Some(raw) = checkout.state().section.properties.get(&p) {
                    let mut reader = SliceReader {
                        bytes: raw,
                        offset: 0,
                        cp,
                    };
                    match reader.value(0) {
                        Ok((node, is_indirect)) => {
                            if is_indirect {
                                indirects.push((i as u32, None));
                            }
                            nodes.push(Some(node));
                            found += 1;
                        }
                        Err(st) => return st,
                    }
                } else {
                    nodes.push(None);
                }
            }
        }
    }

    let mut batch = AllocBatch::new(checkout.state().ma_ptr());
    if let Err(st) = batch.reserve_output_span(avar, var_bytes) {
        return st;
    }
    if !apid.is_null() {
        let _ = batch.reserve_output_span(apid.cast(), n * 4);
    }

    let mut materialized = Vec::with_capacity(n);
    for node_opt in nodes {
        match node_opt {
            Some(node) => match batch.materialize(node) {
                Ok(b) => materialized.push(Some(b)),
                Err(st) => return st,
            },
            None => materialized.push(None),
        }
    }

    let indirect_ptr = if !ppip.is_null() {
        match alloc_indirect_list(&indirects) {
            Ok(p) => p,
            Err(st) => return st,
        }
    } else {
        null_mut()
    };

    // Final validation after all guest allocator callbacks finish.
    if span(avar, var_bytes, true).is_err()
        || span(pcprop_found.cast(), 4, true).is_err()
        || (!apid.is_null() && span(apid.cast(), n * 4, true).is_err())
        || (!ppip.is_null() && span(ppip.cast(), 8, true).is_err())
        || batch.validate_and_write_allocs().is_err()
    {
        if !indirect_ptr.is_null() {
            RtlFreeHeap(process_heap(), 0, indirect_ptr.cast());
        }
        return STATUS_INVALID_PARAMETER;
    }

    for (i, bytes_opt) in materialized.iter().enumerate() {
        let dst = avar.add(i * 24);
        match bytes_opt {
            Some(b) => std::ptr::copy_nonoverlapping(b.as_ptr(), dst, 24),
            None => std::ptr::write_bytes(dst, 0, 24),
        }
    }
    if !apid.is_null() {
        for (i, &pid) in out_pids.iter().enumerate() {
            apid.add(i).write_unaligned(pid);
        }
    }
    if !ppip.is_null() {
        ppip.write_unaligned(indirect_ptr);
    }
    pcprop_found.write_unaligned(found);
    batch.commit();
    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlEnumerateProperties(
    np: *mut c_void,
    flags: u32,
    pkey: *mut u32,
    pcprop: *mut u32,
    aprs: *mut PROPSPEC,
    asps: *mut STATPROPSTG,
) -> NTSTATUS {
    if (flags & !ENUMPROP_NONAMES) != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if span(pkey.cast(), 4, true).is_err() || span(pcprop.cast(), 4, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    let requested = pcprop.read_unaligned() as usize;
    let start_key = pkey.read_unaligned() as usize;
    if requested > 0 && aprs.is_null() && asps.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !aprs.is_null() {
        let bytes = match product(requested, size_of::<PROPSPEC>()) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(aprs.cast(), bytes, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }
    if !asps.is_null() {
        let bytes = match product(requested, size_of::<STATPROPSTG>()) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(asps.cast(), bytes, true).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };

    if requested == 0 {
        pcprop.write_unaligned(0);
        checkout.commit();
        return STATUS_SUCCESS;
    }

    let want_names = (flags & ENUMPROP_NONAMES) == 0;
    let entries: Vec<(u32, u16, Option<Vec<u16>>)> = checkout
        .state()
        .section
        .properties
        .iter()
        .skip(start_key)
        .take(requested)
        .map(|(&pid, raw)| {
            let vt = if raw.len() >= 4 {
                u32::from_le_bytes(raw[0..4].try_into().unwrap()) as u16
            } else {
                VT_EMPTY
            };
            let name = if want_names {
                checkout.state().section.dictionary.get(&pid).cloned()
            } else {
                None
            };
            (pid, vt, name)
        })
        .collect();

    let count = entries.len();
    let mut batch = AllocBatch::new(checkout.state().ma_ptr());
    if !aprs.is_null() {
        let _ = batch.reserve_output_span(aprs.cast(), requested * size_of::<PROPSPEC>());
    }
    if !asps.is_null() {
        let _ = batch.reserve_output_span(asps.cast(), requested * size_of::<STATPROPSTG>());
    }

    let mut out_specs: Vec<PROPSPEC> = Vec::with_capacity(count);
    let mut out_stats: Vec<STATPROPSTG> = Vec::with_capacity(count);
    for (pid, vt, name) in &entries {
        if !aprs.is_null() {
            let spec = if let Some(units) = name {
                let ptr = match batch.alloc_wide_string(units) {
                    Ok(p) => p,
                    Err(st) => return st,
                };
                PROPSPEC {
                    ul_kind: PRSPEC_LPWSTR,
                    _pad0: 0,
                    union_val: ptr as usize,
                }
            } else {
                PROPSPEC {
                    ul_kind: PRSPEC_PROPID,
                    _pad0: 0,
                    union_val: *pid as usize,
                }
            };
            out_specs.push(spec);
        }
        if !asps.is_null() {
            let name_ptr = if let Some(units) = name {
                match batch.alloc_wide_string(units) {
                    Ok(p) => p,
                    Err(st) => return st,
                }
            } else {
                null_mut()
            };
            out_stats.push(STATPROPSTG {
                lpwstr_name: name_ptr,
                propid: *pid,
                vt: *vt,
                _pad0: 0,
            });
        }
    }

    if span(pkey.cast(), 4, true).is_err()
        || span(pcprop.cast(), 4, true).is_err()
        || (!aprs.is_null()
            && span(aprs.cast(), count * size_of::<PROPSPEC>(), true).is_err())
        || (!asps.is_null()
            && span(asps.cast(), count * size_of::<STATPROPSTG>(), true).is_err())
        || batch.validate_and_write_allocs().is_err()
    {
        return STATUS_INVALID_PARAMETER;
    }

    if !aprs.is_null() {
        for (i, spec) in out_specs.into_iter().enumerate() {
            aprs.add(i).write_unaligned(spec);
        }
    }
    if !asps.is_null() {
        for (i, stat) in out_stats.into_iter().enumerate() {
            asps.add(i).write_unaligned(stat);
        }
    }

    pkey.write_unaligned((start_key + count) as u32);
    pcprop.write_unaligned(count as u32);
    batch.commit();
    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryPropertyNames(
    np: *mut c_void,
    cprop: u32,
    apid: *const u32,
    aposz: *mut *mut u16,
) -> NTSTATUS {
    let checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };

    let n = cprop as usize;
    if n == 0 {
        checkout.commit();
        return STATUS_SUCCESS;
    }

    let id_bytes = match product(n, 4) {
        Ok(b) => b,
        Err(st) => return st,
    };
    let out_bytes = match product(n, 8) {
        Ok(b) => b,
        Err(st) => return st,
    };
    if span(apid.cast(), id_bytes, false).is_err() || span(aposz.cast(), out_bytes, true).is_err() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut names: Vec<Option<Vec<u16>>> = Vec::with_capacity(n);
    for i in 0..n {
        let pid = apid.add(i).read_unaligned();
        names.push(checkout.state().section.dictionary.get(&pid).cloned());
    }

    let mut batch = AllocBatch::new(checkout.state().ma_ptr());
    if let Err(st) = batch.reserve_output_span(aposz.cast(), out_bytes) {
        return st;
    }

    let mut ptrs: Vec<*mut u16> = Vec::with_capacity(n);
    for name_opt in names {
        match name_opt {
            Some(units) => match batch.alloc_wide_string(&units) {
                Ok(p) => ptrs.push(p),
                Err(st) => return st,
            },
            None => ptrs.push(null_mut()),
        }
    }

    if span(aposz.cast(), out_bytes, true).is_err() || batch.validate_and_write_allocs().is_err() {
        return STATUS_INVALID_PARAMETER;
    }

    for (i, ptr) in ptrs.into_iter().enumerate() {
        aposz.add(i).write_unaligned(ptr);
    }
    batch.commit();
    checkout.commit();
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlSetPropertyNames(
    np: *mut c_void,
    cprop: u32,
    apid: *const u32,
    aposz: *const *const u16,
) -> NTSTATUS {
    let mut checkout = match HandleCheckout::acquire(np) {
        Ok(c) => c,
        Err(st) => return st,
    };
    if !checkout.state().writeable {
        return STATUS_ACCESS_DENIED;
    }

    let n = cprop as usize;
    if n == 0 {
        checkout.commit();
        return STATUS_SUCCESS;
    }

    let id_bytes = match product(n, 4) {
        Ok(b) => b,
        Err(st) => return st,
    };
    if span(apid.cast(), id_bytes, false).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if !aposz.is_null() {
        let ptr_bytes = match product(n, 8) {
            Ok(b) => b,
            Err(st) => return st,
        };
        if span(aposz.cast(), ptr_bytes, false).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }

    let mut updates: Vec<(u32, Option<Vec<u16>>)> = Vec::with_capacity(n);
    for i in 0..n {
        let pid = apid.add(i).read_unaligned();
        if !is_valid_user_pid(pid) {
            return STATUS_INVALID_PARAMETER;
        }
        let name = if aposz.is_null() {
            None
        } else {
            let p = aposz.add(i).read_unaligned();
            if p.is_null() {
                None
            } else {
                match read_prop_name(p) {
                    Ok(units) => Some(units),
                    Err(st) => return st,
                }
            }
        };
        updates.push((pid, name));
    }

    for (pid, name_opt) in updates {
        match name_opt {
            Some(units) => {
                if let Some(old_pid) = checkout.state().section.find_name_ci(&units) {
                    if old_pid != pid {
                        checkout.state_mut().section.dictionary.remove(&old_pid);
                    }
                }
                checkout.state_mut().section.dictionary.insert(pid, units);
            }
            None => {
                checkout.state_mut().section.dictionary.remove(&pid);
            }
        }
    }

    checkout.state_mut().dirty = true;
    let serialized = match checkout.state().serialize_full() {
        Ok(b) => b,
        Err(st) => return st,
    };

    let ms = checkout.state().ms;
    let _lock = match ms.lock(true) {
        Ok(l) => l,
        Err(st) => return st,
    };
    let mut pv = checkout.state().mapped_mut_ptr();
    if let Err(st) = ms.write_bytes(&mut pv, &serialized) {
        return st;
    }
    checkout.state_mut().set_mapped_ptr(pv);
    checkout.commit();
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{guid, register_vtable_once};
    use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree, PropVariantClear};
    use crate::types::S_OK;
    use std::sync::OnceLock;

    const TEST_FMTID: Guid = guid("11223344-5566-7788-99aa-bbccddeeff00");
    const TEST_CLSID_1: Guid = guid("aabbccdd-1122-3344-5566-77889900aabb");
    const TEST_CLSID_2: Guid = guid("10203040-5060-7080-90a0-b0c0d0e0f001");

    #[repr(C)]
    struct TestAllocator {
        #[allow(dead_code)]
        vtable: *const usize,
        allocs: u32,
        frees: u32,
        fail_at: u32,
        alias_ptr: *mut u8,
    }

    unsafe extern "win64" fn ta_alloc(this: *mut TestAllocator, size: u32) -> *mut c_void {
        (*this).allocs += 1;
        if (*this).allocs == (*this).fail_at {
            return null_mut();
        }
        if !(*this).alias_ptr.is_null() {
            return (*this).alias_ptr.cast();
        }
        CoTaskMemAlloc(size as usize)
    }

    unsafe extern "win64" fn ta_free(this: *mut TestAllocator, p: *mut c_void) {
        (*this).frees += 1;
        if (*this).alias_ptr.is_null() {
            CoTaskMemFree(p);
        }
    }

    impl TestAllocator {
        fn new(fail_at: u32) -> Self {
            static VTBL: OnceLock<[usize; 2]> = OnceLock::new();
            let vtable = register_vtable_once(&VTBL, || {
                [ta_alloc as *const () as usize, ta_free as *const () as usize]
            });
            Self {
                vtable,
                allocs: 0,
                frees: 0,
                fail_at,
                alias_ptr: null_mut(),
            }
        }

        fn ptr(&mut self) -> *mut c_void {
            std::ptr::from_mut(self).cast()
        }
    }

    #[repr(C)]
    struct TestMappedStream {
        #[allow(dead_code)]
        vtable: *const usize,
        buf: *mut Vec<u8>,
        writeable: bool,
        modified: bool,
        flushes: u32,
        opens: u32,
        closes: u32,
        locks: i32,
        mtime: FILETIME,
        ctime: FILETIME,
        atime: FILETIME,
    }

    unsafe extern "win64" fn ms_open(this: *mut TestMappedStream, _np: *mut c_void, phr: *mut i32) {
        (*this).opens += 1;
        phr.write_unaligned(0);
    }
    unsafe extern "win64" fn ms_close(this: *mut TestMappedStream, phr: *mut i32) {
        (*this).closes += 1;
        phr.write_unaligned(0);
    }
    unsafe extern "win64" fn ms_reopen(
        this: *mut TestMappedStream,
        ppv: *mut *mut u8,
        phr: *mut i32,
    ) {
        let v = &mut *(*this).buf;
        ppv.write_unaligned(if v.is_empty() { null_mut() } else { v.as_mut_ptr() });
        phr.write_unaligned(0);
    }
    unsafe extern "win64" fn ms_quiesce(_this: *mut TestMappedStream) {}
    unsafe extern "win64" fn ms_map(
        this: *mut TestMappedStream,
        _create: u8,
        ppv: *mut *mut u8,
    ) {
        let v = &mut *(*this).buf;
        ppv.write_unaligned(if v.is_empty() { null_mut() } else { v.as_mut_ptr() });
    }
    unsafe extern "win64" fn ms_unmap(
        _this: *mut TestMappedStream,
        _flush: u8,
        ppv: *mut *mut u8,
    ) {
        ppv.write_unaligned(null_mut());
    }
    unsafe extern "win64" fn ms_flush(this: *mut TestMappedStream, phr: *mut i32) {
        (*this).flushes += 1;
        (*this).modified = false;
        phr.write_unaligned(0);
    }
    unsafe extern "win64" fn ms_get_size(this: *mut TestMappedStream, phr: *mut i32) -> u32 {
        phr.write_unaligned(0);
        (*(*this).buf).len() as u32
    }
    unsafe extern "win64" fn ms_set_size(
        this: *mut TestMappedStream,
        cb: u32,
        _persistent: u8,
        ppv: *mut *mut u8,
        phr: *mut i32,
    ) {
        let v = &mut *(*this).buf;
        v.resize(cb as usize, 0);
        ppv.write_unaligned(if v.is_empty() { null_mut() } else { v.as_mut_ptr() });
        phr.write_unaligned(0);
    }
    unsafe extern "win64" fn ms_lock(this: *mut TestMappedStream, _excl: u8) -> NTSTATUS {
        (*this).locks += 1;
        STATUS_SUCCESS
    }
    unsafe extern "win64" fn ms_unlock(this: *mut TestMappedStream) -> NTSTATUS {
        (*this).locks -= 1;
        STATUS_SUCCESS
    }
    unsafe extern "win64" fn ms_query_timestamps(
        this: *mut TestMappedStream,
        pspss: *mut STATPROPSETSTG,
        _non_simple: u8,
    ) {
        let mut s = pspss.read_unaligned();
        s.mtime = (*this).mtime;
        s.ctime = (*this).ctime;
        s.atime = (*this).atime;
        pspss.write_unaligned(s);
    }
    unsafe extern "win64" fn ms_query_mtime(_this: *mut TestMappedStream, _pll: *mut i64) -> u8 {
        0
    }
    unsafe extern "win64" fn ms_query_sec(_this: *mut TestMappedStream, _pul: *mut u32) -> u8 {
        0
    }
    unsafe extern "win64" fn ms_is_writeable(this: *mut TestMappedStream) -> u8 {
        (*this).writeable as u8
    }
    unsafe extern "win64" fn ms_is_modified(this: *mut TestMappedStream) -> u8 {
        (*this).modified as u8
    }
    unsafe extern "win64" fn ms_set_modified(this: *mut TestMappedStream) {
        (*this).modified = true;
    }
    unsafe extern "win64" fn ms_get_handle(_this: *mut TestMappedStream) -> *mut c_void {
        null_mut()
    }

    impl TestMappedStream {
        fn new(buf: &mut Vec<u8>, writeable: bool) -> Self {
            static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
            let vtable = register_vtable_once(&VTBL, || {
                [
                    ms_open as *const () as usize,
                    ms_close as *const () as usize,
                    ms_reopen as *const () as usize,
                    ms_quiesce as *const () as usize,
                    ms_map as *const () as usize,
                    ms_unmap as *const () as usize,
                    ms_flush as *const () as usize,
                    ms_get_size as *const () as usize,
                    ms_set_size as *const () as usize,
                    ms_lock as *const () as usize,
                    ms_unlock as *const () as usize,
                    ms_query_timestamps as *const () as usize,
                    ms_query_mtime as *const () as usize,
                    ms_query_sec as *const () as usize,
                    ms_is_writeable as *const () as usize,
                    ms_is_modified as *const () as usize,
                    ms_set_modified as *const () as usize,
                    ms_get_handle as *const () as usize,
                ]
            });
            Self {
                vtable,
                buf: std::ptr::from_mut(buf),
                writeable,
                modified: false,
                flushes: 0,
                opens: 0,
                closes: 0,
                locks: 0,
                mtime: FILETIME::from_u64(0x01d0_0000_0000_0011),
                ctime: FILETIME::from_u64(0x01d0_0000_0000_0022),
                atime: FILETIME::from_u64(0x01d0_0000_0000_0033),
            }
        }

        fn ptr(&mut self) -> *mut c_void {
            std::ptr::from_mut(self).cast()
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn read_wide_ptr(p: *const u16) -> String {
        let mut units = Vec::new();
        let mut i = 0;
        loop {
            let u = p.add(i).read_unaligned();
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16_lossy(&units)
    }

    #[test]
    fn full_lifecycle_names_enum_clsid_and_reopen() {
        unsafe {
            let mut backing = Vec::new();
            let mut ms = TestMappedStream::new(&mut backing, true);
            let mut ma = TestAllocator::new(0);

            // Use intentionally unaligned output buffers.
            let mut raw_os = [0x55u8; 6];
            let p_os = raw_os.as_mut_ptr().add(1).cast::<u32>();
            let mut raw_cp = [0x66u8; 4];
            let p_cp = raw_cp.as_mut_ptr().add(1).cast::<u16>();
            p_cp.write_unaligned(CP_WINUNICODE);
            let mut raw_np = [0x77u8; 10];
            let p_np = raw_np.as_mut_ptr().add(1).cast::<*mut c_void>();

            assert_eq!(
                RtlCreatePropertySet(
                    ms.ptr(),
                    CREATEPROP_CREATE,
                    &TEST_FMTID,
                    &TEST_CLSID_1,
                    ma.ptr(),
                    0x0409,
                    p_os,
                    p_cp,
                    p_np,
                ),
                STATUS_SUCCESS
            );
            let np = p_np.read_unaligned();
            assert!(!np.is_null());
            assert_eq!(p_cp.read_unaligned(), CP_WINUNICODE);
            assert_eq!(p_os.read_unaligned(), OSKIND_WIN32_NT4);
            assert_eq!((raw_os[0], raw_os[5], raw_cp[0], raw_cp[3], raw_np[0], raw_np[9]), (0x55, 0x55, 0x66, 0x66, 0x77, 0x77));

            // Set 3 properties: numeric VT_UI4, named VT_LPWSTR, named VT_BSTR.
            let name_title = wide_z("Title");
            let name_tag = wide_z("Tag");
            let val_title = wide_z("Hello NT4");
            let val_bstr_src = wide_z("BstrVal");
            let bstr = SysAllocStringLen(val_bstr_src.as_ptr(), (val_bstr_src.len() - 1) as u32);
            assert!(!bstr.is_null());

            let specs = [
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 7 },
                PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: name_title.as_ptr() as usize },
                PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: name_tag.as_ptr() as usize },
            ];
            let mut vars = [0u8; 24 * 3];
            vars[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            vars[8..12].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            vars[24..26].copy_from_slice(&VT_LPWSTR.to_le_bytes());
            vars[32..40].copy_from_slice(&(val_title.as_ptr() as usize).to_le_bytes());
            vars[48..50].copy_from_slice(&VT_BSTR.to_le_bytes());
            vars[56..64].copy_from_slice(&(bstr as usize).to_le_bytes());

            let mut out_pids = [0u32; 3];
            assert_eq!(
                RtlSetProperties(
                    np,
                    3,
                    100,
                    specs.as_ptr(),
                    out_pids.as_mut_ptr(),
                    null_mut(),
                    vars.as_ptr(),
                ),
                STATUS_SUCCESS
            );
            SysFreeString(bstr);
            assert_eq!(out_pids, [7, 100, 101]);

            // Explicit RtlSetPropertyNames + RtlQueryPropertyNames.
            let num_name = wide_z("NumericProp");
            let set_ids = [7u32];
            let set_names = [num_name.as_ptr()];
            assert_eq!(
                RtlSetPropertyNames(np, 1, set_ids.as_ptr(), set_names.as_ptr()),
                STATUS_SUCCESS
            );

            let q_ids = [7u32, 100, 999];
            let mut q_names = [null_mut::<u16>(); 3];
            assert_eq!(
                RtlQueryPropertyNames(np, 3, q_ids.as_ptr(), q_names.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read_wide_ptr(q_names[0]), "NumericProp");
            assert_eq!(read_wide_ptr(q_names[1]), "Title");
            assert!(q_names[2].is_null());
            CoTaskMemFree(q_names[0].cast());
            CoTaskMemFree(q_names[1].cast());

            // Update CLSID & flush.
            assert_eq!(RtlSetPropertySetClassId(np, &TEST_CLSID_2), STATUS_SUCCESS);
            assert_eq!(RtlFlushPropertySet(np), STATUS_SUCCESS);
            assert_eq!(ms.flushes, 1);

            // Query stat (unaligned buffer) & verify timestamps/clsid/fmtid.
            let mut raw_stat = [0xaau8; size_of::<STATPROPSETSTG>() + 2];
            let p_stat = raw_stat.as_mut_ptr().add(1).cast::<STATPROPSETSTG>();
            assert_eq!(RtlQueryPropertySet(np, p_stat), STATUS_SUCCESS);
            let stat = p_stat.read_unaligned();
            assert_eq!(stat.fmtid, TEST_FMTID);
            assert_eq!(stat.clsid, TEST_CLSID_2);
            assert_eq!(stat.grf_flags, 0);
            assert_eq!(stat.mtime.to_u64(), 0x01d0_0000_0000_0011);
            assert_eq!(stat.dw_os_version, OSKIND_WIN32_NT4);

            // Paginated RtlEnumerateProperties (page size 2, then remainder).
            let mut key = 0u32;
            let mut cnt = 2u32;
            let mut stats = [STATPROPSTG { lpwstr_name: null_mut(), propid: 0, vt: 0, _pad0: 0 }; 2];
            assert_eq!(
                RtlEnumerateProperties(np, 0, &mut key, &mut cnt, null_mut(), stats.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!((key, cnt), (2, 2));
            assert_eq!((stats[0].propid, stats[0].vt), (7, VT_UI4));
            assert_eq!(read_wide_ptr(stats[0].lpwstr_name), "NumericProp");
            assert_eq!((stats[1].propid, stats[1].vt), (100, VT_LPWSTR));
            assert_eq!(read_wide_ptr(stats[1].lpwstr_name), "Title");
            CoTaskMemFree(stats[0].lpwstr_name.cast());
            CoTaskMemFree(stats[1].lpwstr_name.cast());

            cnt = 2;
            assert_eq!(
                RtlEnumerateProperties(
                    np,
                    ENUMPROP_NONAMES,
                    &mut key,
                    &mut cnt,
                    null_mut(),
                    stats.as_mut_ptr()
                ),
                STATUS_SUCCESS
            );
            assert_eq!((key, cnt), (3, 1));
            assert_eq!((stats[0].propid, stats[0].vt), (101, VT_BSTR));
            assert!(stats[0].lpwstr_name.is_null());

            assert_eq!(RtlClosePropertySet(np), STATUS_SUCCESS);
            assert_eq!((ms.opens, ms.closes, ms.locks), (1, 1, 0));

            // Reopen read-only from the serialized MS-OLEPS stream bytes!
            let mut ms_ro = TestMappedStream::new(&mut backing, false);
            let mut cp_out = 0u16;
            let mut np_ro = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms_ro.ptr(),
                    CREATEPROP_READ,
                    &TEST_FMTID,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp_out,
                    &mut np_ro,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(cp_out, CP_WINUNICODE);

            // Query by case-insensitive name ("TITLE"), numeric PID, PID_CODEPAGE, PID_LOCALE, and missing.
            let upper_title = wide_z("TITLE");
            let q_specs = [
                PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: upper_title.as_ptr() as usize },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 7 },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: PID_CODEPAGE as usize },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: PID_LOCALE as usize },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 999 },
            ];
            let mut q_vars = [0u8; 24 * 5];
            let mut q_pids = [0u32; 5];
            let mut found = 0u32;
            assert_eq!(
                RtlQueryProperties(
                    np_ro,
                    5,
                    q_specs.as_ptr(),
                    q_pids.as_mut_ptr(),
                    null_mut(),
                    q_vars.as_mut_ptr(),
                    &mut found,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(found, 4);
            assert_eq!(q_pids, [100, 7, PID_CODEPAGE, PID_LOCALE, 999]);
            assert_eq!(u16::from_le_bytes([q_vars[0], q_vars[1]]), VT_LPWSTR);
            let title_ptr = usize::from_le_bytes(q_vars[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_ptr(title_ptr), "Hello NT4");
            assert_eq!(u16::from_le_bytes([q_vars[24], q_vars[25]]), VT_UI4);
            assert_eq!(u32::from_le_bytes(q_vars[32..36].try_into().unwrap()), 0x1234_5678);
            assert_eq!(u16::from_le_bytes([q_vars[48], q_vars[49]]), VT_I2);
            assert_eq!(u16::from_le_bytes([q_vars[56], q_vars[57]]), CP_WINUNICODE);
            assert_eq!(u16::from_le_bytes([q_vars[72], q_vars[73]]), VT_UI4);
            assert_eq!(u32::from_le_bytes(q_vars[80..84].try_into().unwrap()), 0x0409);
            assert_eq!(u16::from_le_bytes([q_vars[96], q_vars[97]]), VT_EMPTY);
            for i in 0..5 {
                assert_eq!(PropVariantClear(q_vars.as_mut_ptr().add(i * 24)), S_OK);
            }

            // Read-only handle rejects all mutating operations.
            assert_eq!(RtlSetPropertySetClassId(np_ro, &TEST_CLSID_1), STATUS_ACCESS_DENIED);
            assert_eq!(RtlSetPropertyNames(np_ro, 1, set_ids.as_ptr(), null()), STATUS_ACCESS_DENIED);
            assert_eq!(
                RtlSetProperties(np_ro, 1, 2, q_specs.as_ptr(), null_mut(), null_mut(), null()),
                STATUS_ACCESS_DENIED
            );

            assert_eq!(RtlClosePropertySet(np_ro), STATUS_SUCCESS);
            // Double-close must fail with STATUS_INVALID_HANDLE.
            assert_eq!(RtlClosePropertySet(np_ro), STATUS_INVALID_HANDLE);
        }
    }

    #[test]
    fn dual_section_and_indirect_properties() {
        unsafe {
            let mut backing = Vec::new();
            let mut ma = TestAllocator::new(0);

            // Create DocSummaryInformation section 0.
            let mut ms0 = TestMappedStream::new(&mut backing, true);
            let mut cp = CP_WINUNICODE;
            let mut np0 = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms0.ptr(),
                    CREATEPROP_CREATE | CREATEPROP_NONSIMPLE,
                    &FMTID_DocSummaryInformation,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp,
                    &mut np0,
                ),
                STATUS_SUCCESS
            );

            // Write an indirect VT_STREAM property + verify ppip.
            let spec = PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 10 };
            let mut var = [0u8; 24];
            var[0..2].copy_from_slice(&VT_STREAM.to_le_bytes());
            let mut pip: *mut INDIRECTPROPERTY = null_mut();
            assert_eq!(
                RtlSetProperties(np0, 1, 2, &spec, null_mut(), &mut pip, var.as_ptr()),
                STATUS_SUCCESS
            );
            assert!(!pip.is_null());
            assert_eq!(pip.read_unaligned().index, 0);
            assert!(pip.read_unaligned().posz_name.is_null());
            assert_eq!(pip.add(1).read_unaligned().index, MAXULONG);
            assert_eq!(RtlFreeHeap(process_heap(), 0, pip.cast()), 1);

            // Query indirect property -> returns generated "prop10" name and ppip entry.
            let mut qvar = [0u8; 24];
            let mut found = 0u32;
            let mut qpip: *mut INDIRECTPROPERTY = null_mut();
            assert_eq!(
                RtlQueryProperties(np0, 1, &spec, null_mut(), &mut qpip, qvar.as_mut_ptr(), &mut found),
                STATUS_SUCCESS
            );
            assert_eq!(found, 1);
            assert_eq!(u16::from_le_bytes([qvar[0], qvar[1]]), VT_STREAM);
            let sname = usize::from_le_bytes(qvar[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(read_wide_ptr(sname), "prop10");
            CoTaskMemFree(sname.cast_mut().cast());
            assert!(!qpip.is_null());
            assert_eq!(qpip.read_unaligned().index, 0);
            assert_eq!(qpip.add(1).read_unaligned().index, MAXULONG);
            assert_eq!(RtlFreeHeap(process_heap(), 0, qpip.cast()), 1);

            // Delete indirect property -> ppip reports old name "prop10".
            let mut dpip: *mut INDIRECTPROPERTY = null_mut();
            assert_eq!(
                RtlSetProperties(np0, 1, 2, &spec, null_mut(), &mut dpip, null()),
                STATUS_SUCCESS
            );
            assert!(!dpip.is_null());
            assert_eq!(dpip.read_unaligned().index, 0);
            assert_eq!(read_wide_ptr(dpip.read_unaligned().posz_name), "prop10");
            assert_eq!(RtlFreeHeap(process_heap(), 0, dpip.cast()), 1);

            assert_eq!(RtlFlushPropertySet(np0), STATUS_SUCCESS);
            assert_eq!(RtlClosePropertySet(np0), STATUS_SUCCESS);

            // Add UserDefinedProperties section 1 to the same stream!
            let mut ms1 = TestMappedStream::new(&mut backing, true);
            let mut cp1 = CP_UTF8;
            let mut np1 = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms1.ptr(),
                    CREATEPROP_CREATEIF,
                    &FMTID_UserDefinedProperties,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp1,
                    &mut np1,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(cp1, CP_UTF8);
            assert_eq!(RtlFlushPropertySet(np1), STATUS_SUCCESS);
            assert_eq!(RtlClosePropertySet(np1), STATUS_SUCCESS);

            // Delete only UserDefinedProperties section 1; DocSummaryInformation survives!
            let mut ms_del = TestMappedStream::new(&mut backing, true);
            let mut np_del = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms_del.ptr(),
                    CREATEPROP_DELETE,
                    &FMTID_UserDefinedProperties,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut np_del,
                ),
                STATUS_SUCCESS
            );
            assert!(np_del.is_null());

            let mut ms_chk = TestMappedStream::new(&mut backing, false);
            let mut cp_chk = 0u16;
            let mut np_chk = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms_chk.ptr(),
                    CREATEPROP_READ,
                    &FMTID_UserDefinedProperties,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp_chk,
                    &mut np_chk,
                ),
                STATUS_PROPSET_NOT_FOUND
            );
            assert_eq!(
                RtlCreatePropertySet(
                    ms_chk.ptr(),
                    CREATEPROP_READ,
                    &FMTID_DocSummaryInformation,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp_chk,
                    &mut np_chk,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(RtlClosePropertySet(np_chk), STATUS_SUCCESS);
        }
    }

    #[test]
    fn negative_validation_oom_rollback_and_alias_rejection() {
        unsafe {
            let mut backing = Vec::new();
            let mut ms = TestMappedStream::new(&mut backing, true);
            let mut ma = TestAllocator::new(0);
            let mut cp = CP_WINUNICODE;
            let mut np = null_mut();

            // Invalid flags, null pointers, forged handles.
            assert_eq!(
                RtlCreatePropertySet(ms.ptr(), 0x0080, &TEST_FMTID, null(), ma.ptr(), 0, null_mut(), &mut cp, &mut np),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCreatePropertySet(ms.ptr(), CREATEPROP_CREATE, null(), null(), ma.ptr(), 0, null_mut(), &mut cp, &mut np),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(RtlClosePropertySet(null_mut()), STATUS_INVALID_HANDLE);
            assert_eq!(RtlClosePropertySet(0xDEAD_BEEFusize as *mut c_void), STATUS_INVALID_HANDLE);
            assert_eq!(RtlFlushPropertySet(0xDEAD_BEEFusize as *mut c_void), STATUS_INVALID_HANDLE);

            // Corrupt stream bytes rejected on READ.
            backing.extend_from_slice(&[0u8; 32]);
            let mut ms_bad = TestMappedStream::new(&mut backing, true);
            assert_eq!(
                RtlCreatePropertySet(ms_bad.ptr(), CREATEPROP_READ, &TEST_FMTID, null(), ma.ptr(), 0, null_mut(), &mut cp, &mut np),
                STATUS_INTERNAL_DB_CORRUPTION
            );
            backing.clear();

            // Create valid simple property set with 2 named string properties.
            let mut ms = TestMappedStream::new(&mut backing, true);
            assert_eq!(
                RtlCreatePropertySet(ms.ptr(), CREATEPROP_CREATE, &TEST_FMTID, null(), ma.ptr(), 0, null_mut(), &mut cp, &mut np),
                STATUS_SUCCESS
            );
            // Simple property set rejects indirect VT_STREAM.
            let ind_spec = PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 5 };
            let mut ind_var = [0u8; 24];
            ind_var[0..2].copy_from_slice(&VT_STREAM.to_le_bytes());
            assert_eq!(
                RtlSetProperties(np, 1, 2, &ind_spec, null_mut(), null_mut(), ind_var.as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            // Reserved PIDs rejected.
            let bad_pid = [PID_CODEPAGE];
            let n1 = wide_z("One");
            let n2 = wide_z("Two");
            assert_eq!(
                RtlSetPropertyNames(np, 1, bad_pid.as_ptr(), [n1.as_ptr()].as_ptr()),
                STATUS_INVALID_PARAMETER
            );
            // Valid names on PIDs 2 and 3.
            let pids = [2u32, 3u32];
            assert_eq!(
                RtlSetPropertyNames(np, 2, pids.as_ptr(), [n1.as_ptr(), n2.as_ptr()].as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(RtlClosePropertySet(np), STATUS_SUCCESS);

            // Reopen with allocator that fails on 2nd allocation -> verifies rollback!
            let mut ma_oom = TestAllocator::new(2);
            let mut np2 = null_mut();
            assert_eq!(
                RtlCreatePropertySet(ms.ptr(), CREATEPROP_READ, &TEST_FMTID, null(), ma_oom.ptr(), 0, null_mut(), &mut cp, &mut np2),
                STATUS_SUCCESS
            );
            let mut out_names = [0x55usize as *mut u16; 2];
            assert_eq!(
                RtlQueryPropertyNames(np2, 2, pids.as_ptr(), out_names.as_mut_ptr()),
                STATUS_INSUFFICIENT_RESOURCES
            );
            assert_eq!((ma_oom.allocs, ma_oom.frees), (2, 1));
            assert_eq!(out_names, [0x55usize as *mut u16; 2]);
            assert_eq!(RtlClosePropertySet(np2), STATUS_SUCCESS);

            // Reopen with aliasing allocator -> rejects duplicate pointer without double-free!
            let mut scratch = [0xa5u8; 32];
            let mut ma_alias = TestAllocator::new(0);
            ma_alias.alias_ptr = scratch.as_mut_ptr();
            let mut np3 = null_mut();
            assert_eq!(
                RtlCreatePropertySet(ms.ptr(), CREATEPROP_READ, &TEST_FMTID, null(), ma_alias.ptr(), 0, null_mut(), &mut cp, &mut np3),
                STATUS_SUCCESS
            );
            assert_eq!(
                RtlQueryPropertyNames(np3, 2, pids.as_ptr(), out_names.as_mut_ptr()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(ma_alias.frees, 1);
            assert_eq!(scratch, [0xa5u8; 32]);
            assert_eq!(RtlClosePropertySet(np3), STATUS_SUCCESS);
        }
    }

    #[test]
    fn utf8_codepage_vectors_blob_clsid_and_name_deletion() {
        unsafe {
            let mut backing = Vec::new();
            let mut ms = TestMappedStream::new(&mut backing, true);
            let mut ma = TestAllocator::new(0);
            let mut cp = CP_UTF8;
            let mut np = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms.ptr(),
                    CREATEPROP_CREATE,
                    &TEST_FMTID,
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp,
                    &mut np,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(cp, CP_UTF8);

            // VT_LPSTR, VT_BLOB, VT_CLSID, VT_VECTOR | VT_I4.
            let ansi_val = b"utf8-payload\0";
            let blob_bytes = [0x11u8, 0x22, 0x33, 0x44, 0x55];
            let vec_i4 = [10i32, -20, 30];
            let clsid_val = TEST_CLSID_2;
            let name_a = wide_z("AnsiProp");
            let name_b = wide_z("BlobProp");

            let specs = [
                PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: name_a.as_ptr() as usize },
                PROPSPEC { ul_kind: PRSPEC_LPWSTR, _pad0: 0, union_val: name_b.as_ptr() as usize },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 12 },
                PROPSPEC { ul_kind: PRSPEC_PROPID, _pad0: 0, union_val: 13 },
            ];
            let mut vars = [0u8; 24 * 4];
            // 0: VT_LPSTR
            vars[0..2].copy_from_slice(&VT_LPSTR.to_le_bytes());
            vars[8..16].copy_from_slice(&(ansi_val.as_ptr() as usize).to_le_bytes());
            // 1: VT_BLOB
            vars[24..26].copy_from_slice(&VT_BLOB.to_le_bytes());
            vars[32..36].copy_from_slice(&(blob_bytes.len() as u32).to_le_bytes());
            vars[40..48].copy_from_slice(&(blob_bytes.as_ptr() as usize).to_le_bytes());
            // 2: VT_CLSID
            vars[48..50].copy_from_slice(&VT_CLSID.to_le_bytes());
            vars[56..64].copy_from_slice(&(&clsid_val as *const Guid as usize).to_le_bytes());
            // 3: VT_VECTOR | VT_I4
            vars[72..74].copy_from_slice(&(VT_VECTOR | 3u16).to_le_bytes());
            vars[80..84].copy_from_slice(&(vec_i4.len() as u32).to_le_bytes());
            vars[88..96].copy_from_slice(&(vec_i4.as_ptr() as usize).to_le_bytes());

            let mut pids = [0u32; 4];
            assert_eq!(
                RtlSetProperties(np, 4, 50, specs.as_ptr(), pids.as_mut_ptr(), null_mut(), vars.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(pids, [50, 51, 12, 13]);
            assert_eq!(RtlFlushPropertySet(np), STATUS_SUCCESS);
            assert_eq!(RtlClosePropertySet(np), STATUS_SUCCESS);

            // Reopen with CREATEPROP_WRITE, check values & ANSI flag in STATPROPSETSTG.
            let mut ms2 = TestMappedStream::new(&mut backing, true);
            let mut cp2 = 0u16;
            let mut np2 = null_mut();
            assert_eq!(
                RtlCreatePropertySet(
                    ms2.ptr(),
                    CREATEPROP_WRITE,
                    null(),
                    null(),
                    ma.ptr(),
                    0,
                    null_mut(),
                    &mut cp2,
                    &mut np2,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(cp2, CP_UTF8);

            let mut stat = STATPROPSETSTG {
                fmtid: Guid::ZERO,
                clsid: Guid::ZERO,
                grf_flags: 0,
                mtime: FILETIME::default(),
                ctime: FILETIME::default(),
                atime: FILETIME::default(),
                dw_os_version: 0,
            };
            assert_eq!(RtlQueryPropertySet(np2, &mut stat), STATUS_SUCCESS);
            assert_eq!(stat.fmtid, TEST_FMTID);
            assert_eq!(stat.grf_flags, PROPSETFLAG_ANSI);

            let mut qvars = [0u8; 24 * 4];
            let mut found = 0u32;
            assert_eq!(
                RtlQueryProperties(np2, 4, specs.as_ptr(), null_mut(), null_mut(), qvars.as_mut_ptr(), &mut found),
                STATUS_SUCCESS
            );
            assert_eq!(found, 4);
            let p_ansi = usize::from_le_bytes(qvars[8..16].try_into().unwrap()) as *const u8;
            assert_eq!(std::slice::from_raw_parts(p_ansi, ansi_val.len()), ansi_val);
            assert_eq!(u32::from_le_bytes(qvars[32..36].try_into().unwrap()), 5);
            let p_blob = usize::from_le_bytes(qvars[40..48].try_into().unwrap()) as *const u8;
            assert_eq!(std::slice::from_raw_parts(p_blob, 5), &blob_bytes);
            let p_guid = usize::from_le_bytes(qvars[56..64].try_into().unwrap()) as *const Guid;
            assert_eq!(p_guid.read_unaligned(), TEST_CLSID_2);
            assert_eq!(u32::from_le_bytes(qvars[80..84].try_into().unwrap()), 3);
            let p_vec = usize::from_le_bytes(qvars[88..96].try_into().unwrap()) as *const i32;
            assert_eq!(std::slice::from_raw_parts(p_vec, 3), &vec_i4);
            for i in 0..4 {
                assert_eq!(PropVariantClear(qvars.as_mut_ptr().add(i * 24)), S_OK);
            }

            // Delete property name via aposz = NULL and verify RtlQueryPropertyNames returns NULL.
            let del_ids = [50u32];
            assert_eq!(RtlSetPropertyNames(np2, 1, del_ids.as_ptr(), null()), STATUS_SUCCESS);
            let mut qname = 0x1usize as *mut u16;
            assert_eq!(RtlQueryPropertyNames(np2, 1, del_ids.as_ptr(), &mut qname), STATUS_SUCCESS);
            assert!(qname.is_null());

            assert_eq!(RtlClosePropertySet(np2), STATUS_SUCCESS);
        }
    }
}
