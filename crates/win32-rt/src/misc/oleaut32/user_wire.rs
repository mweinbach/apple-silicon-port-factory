//! Legacy MIDL `[represent_as]` wire-conversion routines exported by oleaut32.dll
//! (ordinals 380-399): `UserHWND_*`, `UserBSTR_*`, `UserVARIANT_*`,
//! `UserEXCEPINFO_*`, and `UserMSG_*`.
//!
//! ABI and ownership follow Microsoft Learn's MIDL `[represent_as]` specification
//! (`<Type>_from_local`, `<Type>_to_local`, `<Type>_free_inst`, `<Type>_free_local`):
//! <https://learn.microsoft.com/windows/win32/midl/represent-as>
//!
//! Wire struct layouts follow Wine 12.0-rc2 IDL definitions (`include/wtypes.idl`,
//! `include/wtypesbase.idl`, `include/oaidl.idl`, `include/ocidl.idl`) and
//! `[MS-OAUT]` 2.2.23 (`FLAGGED_WORD_BLOB`):
//! - `UserHWND`: 8-byte `RemotableHandle` (`fContext = WDT_INPROC_CALL`, `hInproc: i32`).
//! - `UserBSTR`: conformant `FLAGGED_WORD_BLOB` (`fFlags = cBytes | 0xFFFFFFFF`,
//!   `clSize = ceil(cBytes / 2)`, `asData[clSize]`).
//! - `UserVARIANT`: conformant `tagUserVARIANT` / `wireVARIANT_BLOB` (`clSize`,
//!   `rpcReserved`, `ULONGLONG ahData[clSize - 1]`), carrying the NDR32 `_wireVARIANT`
//!   encoding produced and consumed by `oleaut32::marshal`.
//! - `UserEXCEPINFO`: 64-byte Win64 wire `EXCEPINFO` with `wireBSTR` (`FLAGGED_WORD_BLOB*`)
//!   string pointers and zeroed `pvReserved`/`pfnDeferredFillIn` (after invoking
//!   `pfnDeferredFillIn` on `from_local`).
//! - `UserMSG`: 48-byte Win64 wire `MSG` with inline `RemotableHandle` at offset 0.
//!
//! Limits: process-local `WDT_INPROC_CALL` / `MSHCTX_INPROC` scope only (remote
//! `WDT_REMOTE_CALL` handle contexts and `VT_RECORD`/`VT_CLSID` variants raise
//! `RPC_S_CANNOT_SUPPORT`). Wire allocations use the COM task allocator
//! (`CoTaskMemAlloc`/`CoTaskMemFree`).

use super::marshal::{
    check, ndr_user_marshal, NdrAutomationType, WireResult, BAD_STUB, CANNOT_SUPPORT,
    INVALID_BOUND, LIMIT, OUT_OF_MEMORY,
};
use super::{SysAllocStringByteLen, SysFreeString};
use crate::misc::combase::malloc;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use std::ptr::{self, null_mut};

const WDT_INPROC_CALL: u32 = 0x4874_6457;
const WDT_REMOTE_CALL: u32 = 0x5274_6457;
const MSHCTX_INPROC: u32 = 3;

// Standalone flags word with zeroed trailing bytes so NdrGetUserMarshalInfo
// never misinterprets adjacent stack memory as a USER_MARSHAL_CB struct.
static INPROC_FLAGS: [u32; 8] = [MSHCTX_INPROC, 0, 0, 0, 0, 0, 0, 0];

const USER_HWND_BYTES: usize = 8;
const FLAGGED_WORD_BLOB_HEADER: usize = 8;
const FLAGGED_WORD_BLOB_MIN_ALLOC: usize = 12;
const VARIANT_BYTES: usize = 24;
const EXCEPINFO_BYTES: usize = 64;
const MSG_BYTES: usize = 48;

struct OwnedTaskMem(*mut u8);

impl OwnedTaskMem {
    unsafe fn alloc_zeroed(len: usize) -> WireResult<Self> {
        if len == 0 || len > LIMIT {
            return Err(INVALID_BOUND);
        }
        let raw = CoTaskMemAlloc(len).cast::<u8>();
        if raw.is_null() {
            return Err(OUT_OF_MEMORY);
        }
        let guard = Self(raw);
        check(raw, len, true)?;
        ptr::write_bytes(raw, 0, len);
        Ok(guard)
    }

    fn as_ptr(&self) -> *mut u8 {
        self.0
    }

    fn into_raw(self) -> *mut u8 {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for OwnedTaskMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}

struct OwnedBstr(*mut u16);

impl OwnedBstr {
    fn into_raw(self) -> *mut u16 {
        let p = self.0;
        std::mem::forget(self);
        p
    }
}

impl Drop for OwnedBstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SysFreeString(self.0);
            }
        }
    }
}

unsafe fn tracked_bstr(ptr: *mut u16) -> Option<*mut u16> {
    if ptr.is_null() || (ptr as usize) < 4 {
        return None;
    }
    let base = (ptr as *mut u8).sub(4).cast();
    crate::heap::size(base).map(|_| ptr)
}

unsafe fn validate_bstr_read(bstr: *const u16) -> WireResult<u32> {
    if (bstr as usize) < 4 {
        return Err(BAD_STUB);
    }
    let header = (bstr as *const u8).sub(4);
    check(header, 4, false)?;
    let bytes = header.cast::<u32>().read_unaligned();
    if bytes as usize > LIMIT {
        return Err(INVALID_BOUND);
    }
    if bytes != 0 {
        check(bstr.cast(), bytes as usize, false)?;
    }
    Ok(bytes)
}

unsafe fn bstr_to_wire_blob(bstr: *const u16) -> WireResult<OwnedTaskMem> {
    if bstr.is_null() {
        let blob = OwnedTaskMem::alloc_zeroed(FLAGGED_WORD_BLOB_MIN_ALLOC)?;
        blob.as_ptr().cast::<u32>().write_unaligned(u32::MAX);
        blob.as_ptr().add(4).cast::<u32>().write_unaligned(0);
        return Ok(blob);
    }
    let bytes = validate_bstr_read(bstr)?;
    let units = bytes.div_ceil(2);
    let data_bytes = (units as usize)
        .checked_mul(2)
        .ok_or(INVALID_BOUND)?;
    // Reserve at least 12 bytes (sizeof(FLAGGED_WORD_BLOB)) and a trailing
    // zero WCHAR so C callers reading asData[0] never touch out-of-bounds memory.
    let alloc_len = FLAGGED_WORD_BLOB_HEADER
        .checked_add(data_bytes)
        .and_then(|n| n.checked_add(2))
        .ok_or(INVALID_BOUND)?
        .max(FLAGGED_WORD_BLOB_MIN_ALLOC);
    let blob = OwnedTaskMem::alloc_zeroed(alloc_len)?;
    blob.as_ptr().cast::<u32>().write_unaligned(bytes);
    blob.as_ptr().add(4).cast::<u32>().write_unaligned(units);
    if bytes != 0 {
        ptr::copy_nonoverlapping(bstr.cast::<u8>(), blob.as_ptr().add(8), bytes as usize);
    }
    Ok(blob)
}

unsafe fn wire_blob_to_bstr(wire: *const u8) -> WireResult<OwnedBstr> {
    check(wire, FLAGGED_WORD_BLOB_HEADER, false)?;
    let byte_len = wire.cast::<u32>().read_unaligned();
    let units = wire.add(4).cast::<u32>().read_unaligned();
    if byte_len == u32::MAX {
        if units != 0 {
            return Err(BAD_STUB);
        }
        return Ok(OwnedBstr(null_mut()));
    }
    if units != byte_len.div_ceil(2) {
        return Err(BAD_STUB);
    }
    let data_bytes = (units as usize)
        .checked_mul(2)
        .ok_or(INVALID_BOUND)?;
    let total = FLAGGED_WORD_BLOB_HEADER
        .checked_add(data_bytes)
        .ok_or(INVALID_BOUND)?;
    check(wire, total, false)?;
    let src = if byte_len == 0 {
        ptr::null()
    } else {
        wire.add(8)
    };
    let allocated = SysAllocStringByteLen(src, byte_len);
    if allocated.is_null() {
        return Err(OUT_OF_MEMORY);
    }
    Ok(OwnedBstr(allocated))
}

unsafe fn valid_deferred_callback(target: usize) -> bool {
    if target == 0 {
        return false;
    }
    if crate::has_guest_dispatcher() {
        crate::unwind::is_validated_guest_callback_target(target)
    } else {
        crate::kernel32::memory::inaccessible(target, 1, false).is_none()
    }
}

unsafe fn write_wire_out(wire_out: *mut *mut u8, value: OwnedTaskMem) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(value.into_raw());
    Ok(())
}

// ---------------------------------------------------------------------------
// Core conversions
// ---------------------------------------------------------------------------

unsafe fn hwnd_from_local(local: *const usize, wire_out: *mut *mut u8) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(null_mut());
    check(local.cast(), size_of::<usize>(), false)?;
    let raw = local.read_unaligned() as isize;
    let handle = i32::try_from(raw).map_err(|_| BAD_STUB)?;
    let wire = OwnedTaskMem::alloc_zeroed(USER_HWND_BYTES)?;
    wire.as_ptr().cast::<u32>().write_unaligned(WDT_INPROC_CALL);
    wire.as_ptr().add(4).cast::<i32>().write_unaligned(handle);
    write_wire_out(wire_out, wire)
}

unsafe fn hwnd_to_local(wire: *const u8, local: *mut usize) -> WireResult<()> {
    check(wire, USER_HWND_BYTES, false)?;
    check(local.cast(), size_of::<usize>(), true)?;
    let context = wire.cast::<u32>().read_unaligned();
    let handle = wire.add(4).cast::<i32>().read_unaligned();
    match context {
        WDT_INPROC_CALL => {
            local.write_unaligned((handle as isize) as usize);
            Ok(())
        }
        WDT_REMOTE_CALL => Err(CANNOT_SUPPORT),
        _ => Err(BAD_STUB),
    }
}

unsafe fn hwnd_free_inst(wire: *mut u8) -> WireResult<()> {
    if wire.is_null() {
        return Ok(());
    }
    check(wire, USER_HWND_BYTES, false)?;
    CoTaskMemFree(wire.cast());
    Ok(())
}

unsafe fn hwnd_free_local(local: *mut usize) -> WireResult<()> {
    if !local.is_null() {
        check(local.cast(), size_of::<usize>(), false)?;
    }
    Ok(())
}

unsafe fn bstr_from_local(local: *const *mut u16, wire_out: *mut *mut u8) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(null_mut());
    check(local.cast(), size_of::<*mut u16>(), false)?;
    let bstr = local.read_unaligned();
    let blob = bstr_to_wire_blob(bstr)?;
    write_wire_out(wire_out, blob)
}

unsafe fn bstr_to_local(wire: *const u8, local: *mut *mut u16) -> WireResult<()> {
    check(local.cast(), size_of::<*mut u16>(), true)?;
    let fresh = wire_blob_to_bstr(wire)?;
    let old = tracked_bstr(local.read_unaligned());
    local.write_unaligned(fresh.into_raw());
    if let Some(prev) = old {
        SysFreeString(prev);
    }
    Ok(())
}

unsafe fn bstr_free_inst(wire: *mut u8) -> WireResult<()> {
    if wire.is_null() {
        return Ok(());
    }
    check(wire, FLAGGED_WORD_BLOB_HEADER, false)?;
    CoTaskMemFree(wire.cast());
    Ok(())
}

unsafe fn bstr_free_local(local: *mut *mut u16) -> WireResult<()> {
    if local.is_null() {
        return Ok(());
    }
    check(local.cast(), size_of::<*mut u16>(), true)?;
    let bstr = local.read_unaligned();
    if !bstr.is_null() {
        validate_bstr_read(bstr)?;
        local.write_unaligned(null_mut());
        SysFreeString(bstr);
    }
    Ok(())
}

unsafe fn variant_from_local(local: *const u8, wire_out: *mut *mut u8) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(null_mut());
    check(local, VARIANT_BYTES, false)?;
    let flags = INPROC_FLAGS.as_ptr();
    let raw_len = ndr_user_marshal(
        NdrAutomationType::Variant,
        0,
        flags,
        0,
        LIMIT,
        local as usize,
    )?;
    let quads = raw_len.div_ceil(8);
    let total = quads.checked_mul(8).ok_or(INVALID_BOUND)?;
    if quads < 3 || total > LIMIT {
        return Err(INVALID_BOUND);
    }
    let wire = OwnedTaskMem::alloc_zeroed(total)?;
    // If an active IMallocSpy shifted the returned block off an 8-byte boundary,
    // serialize into an aligned scratch buffer so clSize stays at offset 0.
    if (wire.as_ptr() as usize) & 7 == 0 {
        let start = wire.as_ptr() as usize;
        let end = ndr_user_marshal(
            NdrAutomationType::Variant,
            1,
            flags,
            start,
            start.checked_add(total).ok_or(INVALID_BOUND)?,
            local as usize,
        )?;
        if end < start || end - start > total {
            return Err(INVALID_BOUND);
        }
    } else {
        let mut aligned = Vec::new();
        aligned.try_reserve_exact(quads).map_err(|_| OUT_OF_MEMORY)?;
        aligned.resize(quads, 0u64);
        let start = aligned.as_mut_ptr() as usize;
        let end = ndr_user_marshal(
            NdrAutomationType::Variant,
            1,
            flags,
            start,
            start.checked_add(total).ok_or(INVALID_BOUND)?,
            local as usize,
        )?;
        if end < start || end - start > total {
            return Err(INVALID_BOUND);
        }
        check(wire.as_ptr(), total, true)?;
        ptr::copy_nonoverlapping(aligned.as_ptr().cast::<u8>(), wire.as_ptr(), total);
    }
    write_wire_out(wire_out, wire)
}

unsafe fn variant_to_local(wire: *const u8, local: *mut u8) -> WireResult<()> {
    check(wire, 8, false)?;
    check(local, VARIANT_BYTES, true)?;
    let cl_size = wire.cast::<u32>().read_unaligned() as usize;
    let rpc_reserved = wire.add(4).cast::<u32>().read_unaligned();
    if rpc_reserved != 0 {
        return Err(BAD_STUB);
    }
    if cl_size < 3 || cl_size > LIMIT / 8 {
        return Err(INVALID_BOUND);
    }
    let total = cl_size.checked_mul(8).ok_or(INVALID_BOUND)?;
    check(wire, total, false)?;
    let flags = INPROC_FLAGS.as_ptr();
    if (wire as usize) & 7 == 0 {
        let start = wire as usize;
        let _ = ndr_user_marshal(
            NdrAutomationType::Variant,
            2,
            flags,
            start,
            start.checked_add(total).ok_or(INVALID_BOUND)?,
            local as usize,
        )?;
    } else {
        let mut aligned = Vec::new();
        aligned
            .try_reserve_exact(cl_size)
            .map_err(|_| OUT_OF_MEMORY)?;
        aligned.resize(cl_size, 0u64);
        ptr::copy_nonoverlapping(wire, aligned.as_mut_ptr().cast::<u8>(), total);
        let start = aligned.as_mut_ptr() as usize;
        let _ = ndr_user_marshal(
            NdrAutomationType::Variant,
            2,
            flags,
            start,
            start.checked_add(total).ok_or(INVALID_BOUND)?,
            local as usize,
        )?;
    }
    Ok(())
}

unsafe fn variant_free_inst(wire: *mut u8) -> WireResult<()> {
    if wire.is_null() {
        return Ok(());
    }
    check(wire, 8, false)?;
    CoTaskMemFree(wire.cast());
    Ok(())
}

unsafe fn variant_free_local(local: *mut u8) -> WireResult<()> {
    if local.is_null() {
        return Ok(());
    }
    let _ = ndr_user_marshal(
        NdrAutomationType::Variant,
        3,
        ptr::null(),
        0,
        usize::MAX,
        local as usize,
    )?;
    Ok(())
}

unsafe fn excepinfo_from_local(local: *mut u8, wire_out: *mut *mut u8) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(null_mut());
    check(local, EXCEPINFO_BYTES, false)?;

    let pfn = local.add(48).cast::<usize>().read_unaligned();
    if pfn != 0 {
        check(local, EXCEPINFO_BYTES, true)?;
        if !valid_deferred_callback(pfn) {
            return Err(BAD_STUB);
        }
        let hr = crate::call_guest8(pfn, local as u64, 0, 0, 0, 0, 0, 0, 0) as i32;
        if hr < 0 {
            return Err(hr as u32);
        }
        check(local, EXCEPINFO_BYTES, true)?;
        local.add(48).cast::<usize>().write_unaligned(0);
    }

    let w_code = local.cast::<u16>().read_unaligned();
    let w_reserved = local.add(2).cast::<u16>().read_unaligned();
    let src_bstr = local.add(8).cast::<*mut u16>().read_unaligned();
    let desc_bstr = local.add(16).cast::<*mut u16>().read_unaligned();
    let help_bstr = local.add(24).cast::<*mut u16>().read_unaligned();
    let help_ctx = local.add(32).cast::<u32>().read_unaligned();
    let scode = local.add(56).cast::<i32>().read_unaligned();

    let w_src = if src_bstr.is_null() {
        None
    } else {
        Some(bstr_to_wire_blob(src_bstr)?)
    };
    let w_desc = if desc_bstr.is_null() {
        None
    } else {
        Some(bstr_to_wire_blob(desc_bstr)?)
    };
    let w_help = if help_bstr.is_null() {
        None
    } else {
        Some(bstr_to_wire_blob(help_bstr)?)
    };

    let wire = OwnedTaskMem::alloc_zeroed(EXCEPINFO_BYTES)?;
    // Re-check wire_out before transferring ownership of child blobs into wire.
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;

    let p = wire.as_ptr();
    p.cast::<u16>().write_unaligned(w_code);
    p.add(2).cast::<u16>().write_unaligned(w_reserved);
    p.add(8)
        .cast::<*mut u8>()
        .write_unaligned(w_src.map_or(null_mut(), OwnedTaskMem::into_raw));
    p.add(16)
        .cast::<*mut u8>()
        .write_unaligned(w_desc.map_or(null_mut(), OwnedTaskMem::into_raw));
    p.add(24)
        .cast::<*mut u8>()
        .write_unaligned(w_help.map_or(null_mut(), OwnedTaskMem::into_raw));
    p.add(32).cast::<u32>().write_unaligned(help_ctx);
    p.add(40).cast::<usize>().write_unaligned(0);
    p.add(48).cast::<usize>().write_unaligned(0);
    p.add(56).cast::<i32>().write_unaligned(scode);

    wire_out.write_unaligned(wire.into_raw());
    Ok(())
}

unsafe fn excepinfo_to_local(wire: *const u8, local: *mut u8) -> WireResult<()> {
    check(wire, EXCEPINFO_BYTES, false)?;
    check(local, EXCEPINFO_BYTES, true)?;

    let w_code = wire.cast::<u16>().read_unaligned();
    let w_reserved = wire.add(2).cast::<u16>().read_unaligned();
    let w_src = wire.add(8).cast::<*const u8>().read_unaligned();
    let w_desc = wire.add(16).cast::<*const u8>().read_unaligned();
    let w_help = wire.add(24).cast::<*const u8>().read_unaligned();
    let help_ctx = wire.add(32).cast::<u32>().read_unaligned();
    let scode = wire.add(56).cast::<i32>().read_unaligned();

    let b_src = if w_src.is_null() {
        OwnedBstr(null_mut())
    } else {
        wire_blob_to_bstr(w_src)?
    };
    let b_desc = if w_desc.is_null() {
        OwnedBstr(null_mut())
    } else {
        wire_blob_to_bstr(w_desc)?
    };
    let b_help = if w_help.is_null() {
        OwnedBstr(null_mut())
    } else {
        wire_blob_to_bstr(w_help)?
    };

    let old_src = tracked_bstr(local.add(8).cast::<*mut u16>().read_unaligned());
    let old_desc = tracked_bstr(local.add(16).cast::<*mut u16>().read_unaligned());
    let old_help = tracked_bstr(local.add(24).cast::<*mut u16>().read_unaligned());

    ptr::write_bytes(local, 0, EXCEPINFO_BYTES);
    local.cast::<u16>().write_unaligned(w_code);
    local.add(2).cast::<u16>().write_unaligned(w_reserved);
    local.add(8).cast::<*mut u16>().write_unaligned(b_src.into_raw());
    local
        .add(16)
        .cast::<*mut u16>()
        .write_unaligned(b_desc.into_raw());
    local
        .add(24)
        .cast::<*mut u16>()
        .write_unaligned(b_help.into_raw());
    local.add(32).cast::<u32>().write_unaligned(help_ctx);
    local.add(40).cast::<usize>().write_unaligned(0);
    local.add(48).cast::<usize>().write_unaligned(0);
    local.add(56).cast::<i32>().write_unaligned(scode);

    if let Some(prev) = old_src {
        SysFreeString(prev);
    }
    if let Some(prev) = old_desc {
        SysFreeString(prev);
    }
    if let Some(prev) = old_help {
        SysFreeString(prev);
    }
    Ok(())
}

unsafe fn excepinfo_free_inst(wire: *mut u8) -> WireResult<()> {
    if wire.is_null() {
        return Ok(());
    }
    check(wire, EXCEPINFO_BYTES, false)?;
    let b0 = wire.add(8).cast::<*mut u8>().read_unaligned();
    let b1 = wire.add(16).cast::<*mut u8>().read_unaligned();
    let b2 = wire.add(24).cast::<*mut u8>().read_unaligned();
    for b in [b0, b1, b2] {
        if !b.is_null() {
            check(b, FLAGGED_WORD_BLOB_HEADER, false)?;
        }
    }
    for b in [b0, b1, b2] {
        if !b.is_null() && malloc::owns(b.cast()) {
            CoTaskMemFree(b.cast());
        }
    }
    CoTaskMemFree(wire.cast());
    Ok(())
}

unsafe fn excepinfo_free_local(local: *mut u8) -> WireResult<()> {
    if local.is_null() {
        return Ok(());
    }
    check(local, EXCEPINFO_BYTES, true)?;
    let b0 = local.add(8).cast::<*mut u16>().read_unaligned();
    let b1 = local.add(16).cast::<*mut u16>().read_unaligned();
    let b2 = local.add(24).cast::<*mut u16>().read_unaligned();
    for b in [b0, b1, b2] {
        if !b.is_null() {
            validate_bstr_read(b)?;
        }
    }
    local.add(8).cast::<*mut u16>().write_unaligned(null_mut());
    local.add(16).cast::<*mut u16>().write_unaligned(null_mut());
    local.add(24).cast::<*mut u16>().write_unaligned(null_mut());
    local.add(40).cast::<usize>().write_unaligned(0);
    local.add(48).cast::<usize>().write_unaligned(0);
    for b in [b0, b1, b2] {
        if !b.is_null() {
            SysFreeString(b);
        }
    }
    Ok(())
}

unsafe fn msg_from_local(local: *const u8, wire_out: *mut *mut u8) -> WireResult<()> {
    check(wire_out.cast(), size_of::<*mut u8>(), true)?;
    wire_out.write_unaligned(null_mut());
    check(local, MSG_BYTES, false)?;

    let hwnd_raw = local.cast::<usize>().read_unaligned() as isize;
    let hwnd = i32::try_from(hwnd_raw).map_err(|_| BAD_STUB)?;
    let message = local.add(8).cast::<u32>().read_unaligned();
    let w_param = local.add(16).cast::<u64>().read_unaligned();
    let l_param = local.add(24).cast::<i64>().read_unaligned();
    let time = local.add(32).cast::<u32>().read_unaligned();
    let pt_x = local.add(36).cast::<i32>().read_unaligned();
    let pt_y = local.add(40).cast::<i32>().read_unaligned();

    let wire = OwnedTaskMem::alloc_zeroed(MSG_BYTES)?;
    let p = wire.as_ptr();
    p.cast::<u32>().write_unaligned(WDT_INPROC_CALL);
    p.add(4).cast::<i32>().write_unaligned(hwnd);
    p.add(8).cast::<u32>().write_unaligned(message);
    p.add(16).cast::<u64>().write_unaligned(w_param);
    p.add(24).cast::<i64>().write_unaligned(l_param);
    p.add(32).cast::<u32>().write_unaligned(time);
    p.add(36).cast::<i32>().write_unaligned(pt_x);
    p.add(40).cast::<i32>().write_unaligned(pt_y);

    write_wire_out(wire_out, wire)
}

unsafe fn msg_to_local(wire: *const u8, local: *mut u8) -> WireResult<()> {
    check(wire, MSG_BYTES, false)?;
    check(local, MSG_BYTES, true)?;

    let context = wire.cast::<u32>().read_unaligned();
    let hwnd = wire.add(4).cast::<i32>().read_unaligned();
    match context {
        WDT_INPROC_CALL => {}
        WDT_REMOTE_CALL => return Err(CANNOT_SUPPORT),
        _ => return Err(BAD_STUB),
    }

    let message = wire.add(8).cast::<u32>().read_unaligned();
    let w_param = wire.add(16).cast::<u64>().read_unaligned();
    let l_param = wire.add(24).cast::<i64>().read_unaligned();
    let time = wire.add(32).cast::<u32>().read_unaligned();
    let pt_x = wire.add(36).cast::<i32>().read_unaligned();
    let pt_y = wire.add(40).cast::<i32>().read_unaligned();

    ptr::write_bytes(local, 0, MSG_BYTES);
    local.cast::<usize>().write_unaligned((hwnd as isize) as usize);
    local.add(8).cast::<u32>().write_unaligned(message);
    local.add(16).cast::<u64>().write_unaligned(w_param);
    local.add(24).cast::<i64>().write_unaligned(l_param);
    local.add(32).cast::<u32>().write_unaligned(time);
    local.add(36).cast::<i32>().write_unaligned(pt_x);
    local.add(40).cast::<i32>().write_unaligned(pt_y);
    Ok(())
}

unsafe fn msg_free_inst(wire: *mut u8) -> WireResult<()> {
    if wire.is_null() {
        return Ok(());
    }
    check(wire, MSG_BYTES, false)?;
    CoTaskMemFree(wire.cast());
    Ok(())
}

unsafe fn msg_free_local(local: *mut u8) -> WireResult<()> {
    if !local.is_null() {
        check(local, MSG_BYTES, false)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 MIDL [represent_as] entry points (ordinals 380-399)
// ---------------------------------------------------------------------------

macro_rules! rep_checked {
    ($entry:ident, $body:expr) => {{
        if let Err(code) = $body {
            crate::unwind::raise_export_exception(
                $entry as *const () as usize,
                "oleaut32.dll",
                stringify!($entry),
                code,
                &[],
            );
        }
    }};
}

pub unsafe extern "win64" fn UserHWND_from_local(local: *const usize, wire_out: *mut *mut u8) {
    rep_checked!(UserHWND_from_local, hwnd_from_local(local, wire_out));
}

pub unsafe extern "win64" fn UserHWND_to_local(wire: *const u8, local: *mut usize) {
    rep_checked!(UserHWND_to_local, hwnd_to_local(wire, local));
}

pub unsafe extern "win64" fn UserHWND_free_inst(wire: *mut u8) {
    rep_checked!(UserHWND_free_inst, hwnd_free_inst(wire));
}

pub unsafe extern "win64" fn UserHWND_free_local(local: *mut usize) {
    rep_checked!(UserHWND_free_local, hwnd_free_local(local));
}

pub unsafe extern "win64" fn UserBSTR_from_local(local: *const *mut u16, wire_out: *mut *mut u8) {
    rep_checked!(UserBSTR_from_local, bstr_from_local(local, wire_out));
}

pub unsafe extern "win64" fn UserBSTR_to_local(wire: *const u8, local: *mut *mut u16) {
    rep_checked!(UserBSTR_to_local, bstr_to_local(wire, local));
}

pub unsafe extern "win64" fn UserBSTR_free_inst(wire: *mut u8) {
    rep_checked!(UserBSTR_free_inst, bstr_free_inst(wire));
}

pub unsafe extern "win64" fn UserBSTR_free_local(local: *mut *mut u16) {
    rep_checked!(UserBSTR_free_local, bstr_free_local(local));
}

pub unsafe extern "win64" fn UserVARIANT_from_local(local: *const u8, wire_out: *mut *mut u8) {
    rep_checked!(UserVARIANT_from_local, variant_from_local(local, wire_out));
}

pub unsafe extern "win64" fn UserVARIANT_to_local(wire: *const u8, local: *mut u8) {
    rep_checked!(UserVARIANT_to_local, variant_to_local(wire, local));
}

pub unsafe extern "win64" fn UserVARIANT_free_inst(wire: *mut u8) {
    rep_checked!(UserVARIANT_free_inst, variant_free_inst(wire));
}

pub unsafe extern "win64" fn UserVARIANT_free_local(local: *mut u8) {
    rep_checked!(UserVARIANT_free_local, variant_free_local(local));
}

pub unsafe extern "win64" fn UserEXCEPINFO_from_local(local: *mut u8, wire_out: *mut *mut u8) {
    rep_checked!(UserEXCEPINFO_from_local, excepinfo_from_local(local, wire_out));
}

pub unsafe extern "win64" fn UserEXCEPINFO_to_local(wire: *const u8, local: *mut u8) {
    rep_checked!(UserEXCEPINFO_to_local, excepinfo_to_local(wire, local));
}

pub unsafe extern "win64" fn UserEXCEPINFO_free_inst(wire: *mut u8) {
    rep_checked!(UserEXCEPINFO_free_inst, excepinfo_free_inst(wire));
}

pub unsafe extern "win64" fn UserEXCEPINFO_free_local(local: *mut u8) {
    rep_checked!(UserEXCEPINFO_free_local, excepinfo_free_local(local));
}

pub unsafe extern "win64" fn UserMSG_from_local(local: *const u8, wire_out: *mut *mut u8) {
    rep_checked!(UserMSG_from_local, msg_from_local(local, wire_out));
}

pub unsafe extern "win64" fn UserMSG_to_local(wire: *const u8, local: *mut u8) {
    rep_checked!(UserMSG_to_local, msg_to_local(wire, local));
}

pub unsafe extern "win64" fn UserMSG_free_inst(wire: *mut u8) {
    rep_checked!(UserMSG_free_inst, msg_free_inst(wire));
}

pub unsafe extern "win64" fn UserMSG_free_local(local: *mut u8) {
    rep_checked!(UserMSG_free_local, msg_free_local(local));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::{
        SysAllocString, SysAllocStringLen, SysStringByteLen, SysStringLen, VariantInit, VT_BSTR,
        VT_EMPTY, VT_I4, VT_RECORD,
    };

    #[test]
    fn user_wire_exports_registered_by_name_and_ordinal() {
        let cases: &[(u16, &str, *const ())] = &[
            (380, "UserHWND_from_local", UserHWND_from_local as *const ()),
            (381, "UserHWND_to_local", UserHWND_to_local as *const ()),
            (382, "UserHWND_free_inst", UserHWND_free_inst as *const ()),
            (383, "UserHWND_free_local", UserHWND_free_local as *const ()),
            (384, "UserBSTR_from_local", UserBSTR_from_local as *const ()),
            (385, "UserBSTR_to_local", UserBSTR_to_local as *const ()),
            (386, "UserBSTR_free_inst", UserBSTR_free_inst as *const ()),
            (387, "UserBSTR_free_local", UserBSTR_free_local as *const ()),
            (388, "UserVARIANT_from_local", UserVARIANT_from_local as *const ()),
            (389, "UserVARIANT_to_local", UserVARIANT_to_local as *const ()),
            (390, "UserVARIANT_free_inst", UserVARIANT_free_inst as *const ()),
            (391, "UserVARIANT_free_local", UserVARIANT_free_local as *const ()),
            (392, "UserEXCEPINFO_from_local", UserEXCEPINFO_from_local as *const ()),
            (393, "UserEXCEPINFO_to_local", UserEXCEPINFO_to_local as *const ()),
            (394, "UserEXCEPINFO_free_inst", UserEXCEPINFO_free_inst as *const ()),
            (395, "UserEXCEPINFO_free_local", UserEXCEPINFO_free_local as *const ()),
            (396, "UserMSG_from_local", UserMSG_from_local as *const ()),
            (397, "UserMSG_to_local", UserMSG_to_local as *const ()),
            (398, "UserMSG_free_inst", UserMSG_free_inst as *const ()),
            (399, "UserMSG_free_local", UserMSG_free_local as *const ()),
        ];
        for &(ord, name, expected) in cases {
            assert_eq!(crate::lookup("oleaut32.dll", name), Some(expected), "{name}");
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", ord),
                Some(expected),
                "ordinal {ord}"
            );
        }
    }

    #[test]
    fn user_hwnd_roundtrip_unaligned_and_errors() {
        unsafe {
            let mut in_buf = [0xa5u8; 10];
            let mut out_ptr_buf = [0x5au8; 10];
            let mut out_local_buf = [0x3cu8; 10];
            let in_slot = in_buf.as_mut_ptr().add(1).cast::<usize>();
            let out_ptr = out_ptr_buf.as_mut_ptr().add(1).cast::<*mut u8>();
            let out_local = out_local_buf.as_mut_ptr().add(1).cast::<usize>();

            // Sign-extended negative 32-bit HWND value (HWND_TOPMOST = -1).
            in_slot.write_unaligned((-1isize) as usize);
            assert!(hwnd_from_local(in_slot, out_ptr).is_ok());
            let wire = out_ptr.read_unaligned();
            assert!(!wire.is_null());
            assert_eq!(wire.cast::<u32>().read_unaligned(), WDT_INPROC_CALL);
            assert_eq!(wire.add(4).cast::<i32>().read_unaligned(), -1);

            // Unaligned wire copy -> local.
            let mut wire_unaligned = [0xeeu8; 10];
            ptr::copy_nonoverlapping(wire, wire_unaligned.as_mut_ptr().add(1), USER_HWND_BYTES);
            assert!(hwnd_to_local(wire_unaligned.as_ptr().add(1), out_local).is_ok());
            assert_eq!(out_local.read_unaligned(), (-1isize) as usize);
            assert!(hwnd_free_local(out_local).is_ok());
            assert!(hwnd_free_inst(wire).is_ok());
            assert!(hwnd_free_inst(null_mut()).is_ok());
            assert!(hwnd_free_local(null_mut()).is_ok());
            assert_eq!(in_buf[0], 0xa5);
            assert_eq!(in_buf[9], 0xa5);
            assert_eq!(out_local_buf[0], 0x3c);
            assert_eq!(out_local_buf[9], 0x3c);

            // Non-32-bit handle rejected.
            in_slot.write_unaligned(0x0000_0001_2345_6789usize);
            assert_eq!(hwnd_from_local(in_slot, out_ptr), Err(BAD_STUB));
            assert!(out_ptr.read_unaligned().is_null());

            // Remote context rejected with CANNOT_SUPPORT; unknown context -> BAD_STUB.
            let mut remote = [0u32; 2];
            remote[0] = WDT_REMOTE_CALL;
            remote[1] = 0x1234;
            assert_eq!(
                hwnd_to_local(remote.as_ptr().cast(), out_local),
                Err(CANNOT_SUPPORT)
            );
            remote[0] = 0x1122_3344;
            assert_eq!(
                hwnd_to_local(remote.as_ptr().cast(), out_local),
                Err(BAD_STUB)
            );
        }
    }

    #[test]
    fn user_bstr_roundtrip_null_empty_embedded_nul_and_odd_bytes() {
        unsafe {
            // 1. NULL BSTR
            let null_in: *mut u16 = null_mut();
            let mut wire: *mut u8 = null_mut();
            assert!(bstr_from_local(&null_in, &mut wire).is_ok());
            assert!(!wire.is_null());
            assert_eq!(wire.cast::<u32>().read_unaligned(), u32::MAX);
            assert_eq!(wire.add(4).cast::<u32>().read_unaligned(), 0);
            let mut out: *mut u16 = SysAllocString([b'x' as u16, 0].as_ptr());
            assert!(!out.is_null());
            assert!(bstr_to_local(wire, &mut out).is_ok());
            assert!(out.is_null());
            assert!(bstr_free_inst(wire).is_ok());

            // 2. Empty non-null BSTR
            let empty_in = SysAllocString([0u16].as_ptr());
            assert!(!empty_in.is_null());
            assert!(bstr_from_local(&empty_in, &mut wire).is_ok());
            assert_eq!(wire.cast::<u32>().read_unaligned(), 0);
            assert_eq!(wire.add(4).cast::<u32>().read_unaligned(), 0);
            assert!(bstr_to_local(wire, &mut out).is_ok());
            assert!(!out.is_null());
            assert_eq!(SysStringByteLen(out), 0);
            assert!(bstr_free_local(&mut out).is_ok());
            assert!(out.is_null());
            assert!(bstr_free_inst(wire).is_ok());
            SysFreeString(empty_in);

            // 3. Embedded NUL UTF-16 string
            let embedded_in = SysAllocStringLen([b'A' as u16, 0, b'Z' as u16].as_ptr(), 3);
            assert!(bstr_from_local(&embedded_in, &mut wire).is_ok());
            assert_eq!(wire.cast::<u32>().read_unaligned(), 6);
            assert_eq!(wire.add(4).cast::<u32>().read_unaligned(), 3);
            assert!(bstr_to_local(wire, &mut out).is_ok());
            assert_eq!(SysStringLen(out), 3);
            assert_eq!(SysStringByteLen(out), 6);
            assert_eq!(ptr::slice_from_raw_parts(out, 3).as_ref().unwrap(), &[b'A' as u16, 0, b'Z' as u16]);
            assert!(bstr_free_local(&mut out).is_ok());
            assert!(bstr_free_inst(wire).is_ok());
            SysFreeString(embedded_in);

            // 4. Odd-byte binary BSTR (5 bytes)
            let odd_bytes = [0x11u8, 0x22, 0x33, 0x44, 0x55];
            let odd_in = SysAllocStringByteLen(odd_bytes.as_ptr(), 5);
            assert!(bstr_from_local(&odd_in, &mut wire).is_ok());
            assert_eq!(wire.cast::<u32>().read_unaligned(), 5);
            assert_eq!(wire.add(4).cast::<u32>().read_unaligned(), 3);
            assert!(bstr_to_local(wire, &mut out).is_ok());
            assert_eq!(SysStringByteLen(out), 5);
            assert_eq!(
                ptr::slice_from_raw_parts(out.cast::<u8>(), 5).as_ref().unwrap(),
                &odd_bytes
            );
            assert!(bstr_free_local(&mut out).is_ok());
            assert!(bstr_free_inst(wire).is_ok());
            SysFreeString(odd_in);

            // 5. Corrupt wire headers rejected
            let bad_null = [u32::MAX, 1u32];
            assert_eq!(bstr_to_local(bad_null.as_ptr().cast(), &mut out), Err(BAD_STUB));
            let bad_len = [6u32, 2u32, 0, 0];
            assert_eq!(bstr_to_local(bad_len.as_ptr().cast(), &mut out), Err(BAD_STUB));
        }
    }

    #[test]
    fn user_variant_roundtrip_unaligned_and_errors() {
        unsafe {
            let mut src_buf = [0xaau8; 26];
            let src = src_buf.as_mut_ptr().add(1);
            VariantInit(src);
            src.cast::<u16>().write_unaligned(VT_BSTR);
            let s = SysAllocString([b'O' as u16, b'K' as u16, 0].as_ptr());
            src.add(8).cast::<*mut u16>().write_unaligned(s);

            let mut wire: *mut u8 = null_mut();
            assert!(variant_from_local(src, &mut wire).is_ok());
            assert!(!wire.is_null());
            let cl_size = wire.cast::<u32>().read_unaligned() as usize;
            assert!(cl_size >= 3);
            assert_eq!(wire.add(4).cast::<u32>().read_unaligned(), 0);

            // Copy wire blob to an unaligned address and unmarshal to an unaligned VARIANT.
            let total = cl_size * 8;
            let mut unaligned_wire = vec![0x77u8; total + 2];
            ptr::copy_nonoverlapping(wire, unaligned_wire.as_mut_ptr().add(1), total);
            let mut dst_buf = [0xbbu8; 26];
            let dst = dst_buf.as_mut_ptr().add(1);
            VariantInit(dst);
            assert!(variant_to_local(unaligned_wire.as_ptr().add(1), dst).is_ok());
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_BSTR);
            let got = dst.add(8).cast::<*mut u16>().read_unaligned();
            assert!(!got.is_null() && got != s);
            assert_eq!(SysStringLen(got), 2);
            assert_eq!(ptr::slice_from_raw_parts(got, 2).as_ref().unwrap(), &[b'O' as u16, b'K' as u16]);

            assert!(variant_free_local(dst).is_ok());
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_EMPTY);
            assert!(variant_free_inst(wire).is_ok());
            assert!(variant_free_local(src).is_ok());
            assert_eq!(src_buf[0], 0xaa);
            assert_eq!(src_buf[25], 0xaa);
            assert_eq!(dst_buf[0], 0xbb);
            assert_eq!(dst_buf[25], 0xbb);

            // Unsupported VT_RECORD raises CANNOT_SUPPORT.
            let mut rec = [0u8; 24];
            rec.as_mut_ptr().cast::<u16>().write_unaligned(VT_RECORD);
            assert_eq!(variant_from_local(rec.as_ptr(), &mut wire), Err(CANNOT_SUPPORT));
            assert!(wire.is_null());

            // Nonzero rpcReserved -> BAD_STUB; tiny clSize -> INVALID_BOUND.
            let bad_res = [3u32, 1u32, VT_I4 as u32, 0, 0, 0];
            assert_eq!(variant_to_local(bad_res.as_ptr().cast(), dst), Err(BAD_STUB));
            let bad_cl = [2u32, 0u32, 0, 0];
            assert_eq!(variant_to_local(bad_cl.as_ptr().cast(), dst), Err(INVALID_BOUND));
        }
    }

    #[test]
    fn user_excepinfo_roundtrip_deferred_callback_and_errors() {
        unsafe extern "win64" fn fill_ok(ex: *mut u8) -> i32 {
            ex.cast::<u16>().write_unaligned(1042);
            let desc = SysAllocString([b'E' as u16, b'r' as u16, b'r' as u16, 0].as_ptr());
            ex.add(16).cast::<*mut u16>().write_unaligned(desc);
            ex.add(32).cast::<u32>().write_unaligned(77);
            ex.add(48).cast::<usize>().write_unaligned(0);
            ex.add(56).cast::<i32>().write_unaligned(0x8002_0009u32 as i32);
            0
        }

        unsafe extern "win64" fn fill_fail(_ex: *mut u8) -> i32 {
            0x8000_4005u32 as i32
        }

        unsafe {
            let mut local = [0u8; EXCEPINFO_BYTES];
            let src_bstr = SysAllocString([b'S' as u16, b'r' as u16, b'c' as u16, 0].as_ptr());
            local.as_mut_ptr().add(8).cast::<*mut u16>().write_unaligned(src_bstr);
            local
                .as_mut_ptr()
                .add(48)
                .cast::<usize>()
                .write_unaligned(fill_ok as *const () as usize);

            let mut wire: *mut u8 = null_mut();
            assert!(excepinfo_from_local(local.as_mut_ptr(), &mut wire).is_ok());
            assert!(!wire.is_null());
            assert_eq!(local.as_ptr().add(48).cast::<usize>().read_unaligned(), 0);
            assert_eq!(wire.add(48).cast::<usize>().read_unaligned(), 0);
            assert_eq!(wire.cast::<u16>().read_unaligned(), 1042);
            assert_eq!(wire.add(32).cast::<u32>().read_unaligned(), 77);
            assert_eq!(wire.add(56).cast::<i32>().read_unaligned(), 0x8002_0009u32 as i32);

            let mut out_buf = [0xccu8; EXCEPINFO_BYTES + 2];
            let out = out_buf.as_mut_ptr().add(1);
            ptr::write_bytes(out, 0, EXCEPINFO_BYTES);
            assert!(excepinfo_to_local(wire, out).is_ok());
            assert_eq!(out.cast::<u16>().read_unaligned(), 1042);
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 77);
            assert_eq!(out.add(56).cast::<i32>().read_unaligned(), 0x8002_0009u32 as i32);
            let out_src = out.add(8).cast::<*mut u16>().read_unaligned();
            let out_desc = out.add(16).cast::<*mut u16>().read_unaligned();
            let out_help = out.add(24).cast::<*mut u16>().read_unaligned();
            assert_eq!(SysStringLen(out_src), 3);
            assert_eq!(SysStringLen(out_desc), 3);
            assert!(out_help.is_null());

            assert!(excepinfo_free_local(out).is_ok());
            assert!(out.add(8).cast::<*mut u16>().read_unaligned().is_null());
            assert!(out.add(16).cast::<*mut u16>().read_unaligned().is_null());
            assert!(excepinfo_free_inst(wire).is_ok());
            assert!(excepinfo_free_local(local.as_mut_ptr()).is_ok());
            assert_eq!(out_buf[0], 0xcc);
            assert_eq!(out_buf[EXCEPINFO_BYTES + 1], 0xcc);

            // Failing deferred fill-in returns the callback HRESULT and allocates nothing.
            let mut fail_local = [0u8; EXCEPINFO_BYTES];
            fail_local
                .as_mut_ptr()
                .add(48)
                .cast::<usize>()
                .write_unaligned(fill_fail as *const () as usize);
            assert_eq!(
                excepinfo_from_local(fail_local.as_mut_ptr(), &mut wire),
                Err(0x8000_4005u32)
            );
            assert!(wire.is_null());
        }
    }

    #[test]
    fn user_msg_roundtrip_unaligned_and_errors() {
        unsafe {
            let mut in_buf = [0x11u8; MSG_BYTES + 2];
            let inp = in_buf.as_mut_ptr().add(1);
            ptr::write_bytes(inp, 0, MSG_BYTES);
            inp.cast::<usize>().write_unaligned(0x0012_3456);
            inp.add(8).cast::<u32>().write_unaligned(0x0100); // WM_KEYDOWN
            inp.add(16).cast::<u64>().write_unaligned(0x41);
            inp.add(24).cast::<i64>().write_unaligned(-0x1234_5678);
            inp.add(32).cast::<u32>().write_unaligned(987_654);
            inp.add(36).cast::<i32>().write_unaligned(-120);
            inp.add(40).cast::<i32>().write_unaligned(480);

            let mut wire: *mut u8 = null_mut();
            assert!(msg_from_local(inp, &mut wire).is_ok());
            assert!(!wire.is_null());
            assert_eq!(wire.cast::<u32>().read_unaligned(), WDT_INPROC_CALL);
            assert_eq!(wire.add(4).cast::<i32>().read_unaligned(), 0x0012_3456);

            let mut out_buf = [0x22u8; MSG_BYTES + 2];
            let out = out_buf.as_mut_ptr().add(1);
            assert!(msg_to_local(wire, out).is_ok());
            assert_eq!(out.cast::<usize>().read_unaligned(), 0x0012_3456);
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 0x0100);
            assert_eq!(out.add(16).cast::<u64>().read_unaligned(), 0x41);
            assert_eq!(out.add(24).cast::<i64>().read_unaligned(), -0x1234_5678);
            assert_eq!(out.add(32).cast::<u32>().read_unaligned(), 987_654);
            assert_eq!(out.add(36).cast::<i32>().read_unaligned(), -120);
            assert_eq!(out.add(40).cast::<i32>().read_unaligned(), 480);
            assert!(msg_free_local(out).is_ok());
            assert!(msg_free_inst(wire).is_ok());
            assert_eq!(in_buf[0], 0x11);
            assert_eq!(in_buf[MSG_BYTES + 1], 0x11);
            assert_eq!(out_buf[0], 0x22);
            assert_eq!(out_buf[MSG_BYTES + 1], 0x22);

            // Remote context rejected.
            let mut remote = [0u8; MSG_BYTES];
            remote.as_mut_ptr().cast::<u32>().write_unaligned(WDT_REMOTE_CALL);
            assert_eq!(msg_to_local(remote.as_ptr(), out), Err(CANNOT_SUPPORT));
        }
    }
}
