//! Guest-local MAPI utility exports (`CchOfEncoding@4`, `EncodeID@12`,
//! `FDecodeID@12`, `FtDivFtBogus@20`, and `UNKOBJ_*`) for `mapi32.dll` and
//! `mapistub.dll`.
//!
//! Corroborated static ABI & behavior evidence:
//! - Retail Windows 10/11 x64 `mapi32.dll` (`1.0.2536.0`, SHA256
//!   `21b1e4ff35b74370b2451baaad65bbcd20b94950e52622376d2be9801660f441`):
//!   Win64 parameter registers/widths and return conventions for all 12 exports
//!   (ord 127 RVA `0xff40`, ord 156..163 RVAs `0x115c0..0x11c00`,
//!   ord 204..206 RVAs `0x13c80..0x13e50`).
//! - Retail Microsoft Outlook 2016 x64 `OLMAPI32.DLL` (KB5002919, SHA256
//!   `6fb8b4ae66f7c56e7f0a6b7a298a03c58245054a471769709fac5a435ca58a01`):
//!   Win64 `UNKOBJ` (`+0x00` `lpVtbl`, `+0x48` `punkinst`, `+0x58` `hHeap`) and
//!   `UNKINST` (`+0x00` `lpfAllocateBuffer`, `+0x08` `lpfAllocateMore`,
//!   `+0x10` `lpfFreeBuffer`, `+0x20` `hInst`) layouts plus `FtDivFtBogus`
//!   (RVA `0x41c7f0`) and `UNKOBJ_*` (RVAs `0xfc98`, `0x1fd64`, `0x10f30`,
//!   `0x458984`, `0xf2a0`, `0x10ae0`, `0x118f4`, `0x458a00`).
//! - Retail Microsoft Exchange MAPI CDO `EXMAPI32.DLL` (SHA256
//!   `5fc515d1c9bb877b7ef85dc0cf809032619e5ba359980a536b49d5da41e1db4c`):
//!   45-byte-chunk uuencode format for `CchOfEncoding@4` (RVA `0x72d4e`),
//!   `EncodeID@12` (RVA `0x72dad`), and `FDecodeID@12` (RVA `0x72ea1`), plus
//!   cross-verification of `FtDivFtBogus@20` (RVA `0x72ad4`) and `UNKOBJ_*`.

use super::validation::{readable, string_bytes, writable};
use super::*;
use crate::kernel32::memory::{GetProcessHeap, HeapReAlloc};
use crate::misc::combase::interface::validate_function;
use crate::types::{HANDLE, HINSTANCE};
use crate::user32::misc::{LoadStringA, LoadStringW};
use std::mem::size_of;

const UU_LINE_BYTES: u32 = 45;
const REM_CHARS: [u32; 3] = [0, 2, 3];

// Verified Win64 UNKOBJ / UNKINST field offsets (OLMAPI32.DLL x64).
const UNKOBJ_UNKINST_OFF: usize = 0x48;
const UNKOBJ_HEAP_OFF: usize = 0x58;
const UNKINST_ALLOC_OFF: usize = 0x00;
const UNKINST_ALLOC_MORE_OFF: usize = 0x08;
const UNKINST_FREE_OFF: usize = 0x10;
const UNKINST_HINST_OFF: usize = 0x20;

#[inline]
fn uu_enc(val: u8) -> u8 {
    let v = val & 0x3F;
    if v == 0 {
        0x60
    } else {
        v + 0x20
    }
}

#[inline]
fn uu_valid_char(ch: u8) -> bool {
    (0x20..=0x60).contains(&ch)
}

#[inline]
fn uu_dec(ch: u8) -> u8 {
    (ch - 0x20) & 0x3F
}

fn chunk_encoded_chars(n: usize) -> Option<usize> {
    (n / 3)
        .checked_mul(4)?
        .checked_add(REM_CHARS[n % 3] as usize)
}

fn exact_encoded_bytes_with_nul(cb: usize) -> Option<usize> {
    if cb == 0 {
        return Some(1);
    }
    let line = UU_LINE_BYTES as usize;
    let full_lines = cb / line;
    let rem = cb % line;
    let full_chars = full_lines.checked_mul(61)?;
    let rem_chars = if rem == 0 {
        0
    } else {
        1usize.checked_add(chunk_encoded_chars(rem)?)?
    };
    full_chars.checked_add(rem_chars)?.checked_add(1)
}

fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

fn check_callback(callback: LPVOID, builtin: *const ()) -> Result<(), SCODE> {
    if callback.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    if callback as *const () != builtin && validate_function(callback as usize).is_err() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn read_unkinst_ptr(punkobj: LPVOID) -> Result<usize, SCODE> {
    if punkobj.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let field = (punkobj as usize)
        .checked_add(UNKOBJ_UNKINST_OFF)
        .ok_or(MAPI_E_INVALID_PARAMETER)?;
    if !readable(field, size_of::<usize>()) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let unkinst = (field as *const usize).read_unaligned();
    if unkinst == 0 {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    Ok(unkinst)
}

unsafe fn read_unkinst_field(punkobj: LPVOID, offset: usize) -> Result<usize, SCODE> {
    let unkinst = read_unkinst_ptr(punkobj)?;
    let field = unkinst
        .checked_add(offset)
        .ok_or(MAPI_E_INVALID_PARAMETER)?;
    if !readable(field, size_of::<usize>()) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    Ok((field as *const usize).read_unaligned())
}

unsafe fn ensure_co_heap(punkobj: LPVOID) -> Result<HANDLE, SCODE> {
    if punkobj.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let field = (punkobj as usize)
        .checked_add(UNKOBJ_HEAP_OFF)
        .ok_or(MAPI_E_INVALID_PARAMETER)?;
    if !readable(field, size_of::<HANDLE>()) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let existing = (field as *const HANDLE).read_unaligned();
    if !existing.is_null() {
        return Ok(existing);
    }
    if !writable(field, size_of::<HANDLE>()) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let heap = GetProcessHeap();
    if heap.is_null() {
        return Err(MAPI_E_NOT_ENOUGH_MEMORY);
    }
    (field as *mut HANDLE).write_unaligned(heap);
    Ok(heap)
}

unsafe fn encode_chunks(mut src: *const u8, mut rem: usize, mut dst: *mut u8) {
    let mut chunk = [0u8; UU_LINE_BYTES as usize];
    let mut out = [0u8; 61];
    while rem > 0 {
        let n = rem.min(UU_LINE_BYTES as usize);
        ptr::copy_nonoverlapping(src, chunk.as_mut_ptr(), n);
        out[0] = uu_enc(n as u8);
        let mut o = 1usize;
        let mut i = 0usize;
        while i < n {
            let b0 = chunk[i];
            let b1 = if i + 1 < n { chunk[i + 1] } else { 0 };
            out[o] = uu_enc(b0 >> 2);
            out[o + 1] = uu_enc(((b0 & 0x03) << 4) | (b1 >> 4));
            o += 2;
            if i + 1 < n {
                let b2 = if i + 2 < n { chunk[i + 2] } else { 0 };
                out[o] = uu_enc(((b1 & 0x0F) << 2) | (b2 >> 6));
                o += 1;
                if i + 2 < n {
                    out[o] = uu_enc(b2 & 0x3F);
                    o += 1;
                }
            }
            i += 3;
        }
        ptr::copy_nonoverlapping(out.as_ptr(), dst, o);
        src = src.add(n);
        dst = dst.add(o);
        rem -= n;
    }
    ptr::write_unaligned(dst, 0);
}

unsafe fn decode_chunks(src: *const u8, total_len: usize, mut dst: *mut u8) {
    let mut pos = 0usize;
    while pos < total_len {
        let chunk_bytes = uu_dec(ptr::read_unaligned(src.add(pos))) as usize;
        pos += 1;
        let mut rem = chunk_bytes;
        while rem > 0 {
            let v0 = uu_dec(ptr::read_unaligned(src.add(pos)));
            let v1 = uu_dec(ptr::read_unaligned(src.add(pos + 1)));
            ptr::write_unaligned(dst, (v0 << 2) | (v1 >> 4));
            dst = dst.add(1);
            if rem == 1 {
                pos += 2;
                break;
            }
            let v2 = uu_dec(ptr::read_unaligned(src.add(pos + 2)));
            ptr::write_unaligned(dst, ((v1 & 0x0F) << 4) | (v2 >> 2));
            dst = dst.add(1);
            if rem == 2 {
                pos += 3;
                break;
            }
            let v3 = uu_dec(ptr::read_unaligned(src.add(pos + 3)));
            ptr::write_unaligned(dst, ((v2 & 0x03) << 6) | v3);
            dst = dst.add(1);
            pos += 4;
            rem -= 3;
        }
    }
}

/// Computes the character buffer size (including chunk length prefixes and NUL
/// terminator) required by `EncodeID` for `cb` binary bytes (`CchOfEncoding@4`,
/// ord 206).
pub(crate) unsafe extern "win64" fn CchOfEncoding(cb: ULONG) -> ULONG {
    let q3 = cb / 3;
    let r3 = (cb % 3) as usize;
    q3.wrapping_mul(4)
        .wrapping_add(REM_CHARS[r3])
        .wrapping_add(cb / UU_LINE_BYTES)
        .wrapping_add(2)
}

/// Encodes `cb` bytes from `lpb` into a NUL-terminated 45-byte-chunk uuencoded
/// ASCII string at `lpsz` (`EncodeID@12`, ord 204).
pub(crate) unsafe extern "win64" fn EncodeID(lpb: *const u8, cb: ULONG, lpsz: LPSTR) {
    if lpsz.is_null() {
        return;
    }
    let cb_usize = cb as usize;
    if cb_usize == 0 {
        if writable(lpsz as usize, 1) {
            ptr::write_unaligned(lpsz, 0);
        }
        return;
    }
    let Some(out_len) = exact_encoded_bytes_with_nul(cb_usize) else {
        return;
    };
    if lpb.is_null()
        || !readable(lpb as usize, cb_usize)
        || !writable(lpsz as usize, out_len)
    {
        return;
    }
    if ranges_overlap(lpb as usize, cb_usize, lpsz as usize, out_len) {
        let mut copy = Vec::new();
        if copy.try_reserve_exact(cb_usize).is_err() {
            return;
        }
        copy.resize(cb_usize, 0);
        ptr::copy_nonoverlapping(lpb, copy.as_mut_ptr(), cb_usize);
        encode_chunks(copy.as_ptr(), cb_usize, lpsz);
    } else {
        encode_chunks(lpb, cb_usize, lpsz);
    }
}

/// Decodes a 45-byte-chunk uuencoded ASCII string at `lpsz` into `lpb` and
/// writes the decoded byte count to `*lpcb` (`FDecodeID@12`, ord 205).
pub(crate) unsafe extern "win64" fn FDecodeID(
    lpsz: LPCSTR,
    lpb: *mut u8,
    lpcb: *mut ULONG,
) -> BOOL {
    if lpcb.is_null() || !writable(lpcb as usize, size_of::<ULONG>()) {
        return FALSE;
    }
    ptr::write_unaligned(lpcb, 0);
    if lpsz.is_null() {
        return FALSE;
    }
    let Some(bytes_with_nul) = string_bytes(lpsz as usize, false) else {
        return FALSE;
    };
    let total_len = bytes_with_nul - 1;
    if total_len == 0 {
        return TRUE;
    }

    // Pass 1: validate every chunk header, payload character, and total length
    // before writing any decoded output.
    let mut pos = 0usize;
    let mut decoded_len = 0usize;
    while pos < total_len {
        let len_ch = ptr::read_unaligned(lpsz.add(pos));
        if !uu_valid_char(len_ch) {
            return FALSE;
        }
        let chunk_bytes = uu_dec(len_ch) as usize;
        let Some(chunk_chars) = chunk_encoded_chars(chunk_bytes) else {
            return FALSE;
        };
        let Some(next_pos) = pos.checked_add(1).and_then(|p| p.checked_add(chunk_chars)) else {
            return FALSE;
        };
        if next_pos > total_len {
            return FALSE;
        }
        for i in (pos + 1)..next_pos {
            if !uu_valid_char(ptr::read_unaligned(lpsz.add(i))) {
                return FALSE;
            }
        }
        let Some(next_decoded) = decoded_len.checked_add(chunk_bytes) else {
            return FALSE;
        };
        if next_decoded > u32::MAX as usize {
            return FALSE;
        }
        decoded_len = next_decoded;
        pos = next_pos;
    }

    if decoded_len > 0 {
        if lpb.is_null() || !writable(lpb as usize, decoded_len) {
            return FALSE;
        }
        if ranges_overlap(lpsz as usize, bytes_with_nul, lpb as usize, decoded_len) {
            let mut copy = Vec::new();
            if copy.try_reserve_exact(total_len).is_err() {
                return FALSE;
            }
            copy.resize(total_len, 0);
            ptr::copy_nonoverlapping(lpsz, copy.as_mut_ptr(), total_len);
            decode_chunks(copy.as_ptr(), total_len, lpb);
        } else {
            decode_chunks(lpsz, total_len, lpb);
        }
    }

    ptr::write_unaligned(lpcb, decoded_len as ULONG);
    TRUE
}

/// Reciprocal-multiply 64-bit FILETIME division helper: computes the upper 64
/// bits of `u128(ft_left) * u128(ft_right)` shifted right by `shift` using the
/// exact retail 32-bit half-shift semantics (`FtDivFtBogus@20`, ord 127).
pub(crate) unsafe extern "win64" fn FtDivFtBogus(
    ft_left: LONGLONG,
    ft_right: LONGLONG,
    shift: ULONG,
) -> LONGLONG {
    let upper = ((u128::from(ft_left as u64) * u128::from(ft_right as u64)) >> 64) as u64;
    let lo = upper as u32;
    let hi = (upper >> 32) as u32;
    let s = shift & 0x1F;
    let res_lo = lo.wrapping_shr(s) | hi.wrapping_shl(32u32.wrapping_sub(s));
    let res_hi = hi.wrapping_shr(s);
    ((u64::from(res_hi) << 32) | u64::from(res_lo)) as LONGLONG
}

/// Allocates `cb` bytes via `punkobj->punkinst->lpfAllocateBuffer`
/// (`UNKOBJ_ScAllocate@12`, ord 156).
pub(crate) unsafe extern "win64" fn UNKOBJ_ScAllocate(
    punkobj: LPVOID,
    cb: ULONG,
    lppv: *mut LPVOID,
) -> SCODE {
    if lppv.is_null() || !writable(lppv as usize, size_of::<LPVOID>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let alloc_fn = match read_unkinst_field(punkobj, UNKINST_ALLOC_OFF) {
        Ok(p) => p as LPVOID,
        Err(sc) => {
            write_null_out(lppv);
            return sc;
        }
    };
    if let Err(sc) = check_callback(alloc_fn, MAPIAllocateBuffer as *const ()) {
        write_null_out(lppv);
        return sc;
    }
    call_allocate_buffer(alloc_fn, cb, lppv)
}

/// Allocates `cb` bytes linked to `lp_orig` via
/// `punkobj->punkinst->lpfAllocateMore`, or delegates to `lpfAllocateBuffer`
/// when `lp_orig` is NULL (`UNKOBJ_ScAllocateMore@16`, ord 157).
pub(crate) unsafe extern "win64" fn UNKOBJ_ScAllocateMore(
    punkobj: LPVOID,
    cb: ULONG,
    lp_orig: LPVOID,
    lppv: *mut LPVOID,
) -> SCODE {
    if lppv.is_null() || !writable(lppv as usize, size_of::<LPVOID>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    if lp_orig.is_null() {
        return UNKOBJ_ScAllocate(punkobj, cb, lppv);
    }
    let more_fn = match read_unkinst_field(punkobj, UNKINST_ALLOC_MORE_OFF) {
        Ok(p) => p as LPVOID,
        Err(sc) => {
            write_null_out(lppv);
            return sc;
        }
    };
    if let Err(sc) = check_callback(more_fn, MAPIAllocateMore as *const ()) {
        write_null_out(lppv);
        return sc;
    }
    call_allocate_more(more_fn, cb, lp_orig, lppv)
}

/// Frees `pv` via `punkobj->punkinst->lpfFreeBuffer`. When `pv == punkobj`,
/// clears `punkobj->lpVtbl` before releasing (`UNKOBJ_Free@8`, ord 158).
pub(crate) unsafe extern "win64" fn UNKOBJ_Free(punkobj: LPVOID, pv: LPVOID) {
    if pv.is_null() {
        return;
    }
    let Ok(free_fn) = read_unkinst_field(punkobj, UNKINST_FREE_OFF) else {
        return;
    };
    let free_fn = free_fn as LPVOID;
    if check_callback(free_fn, MAPIFreeBuffer as *const ()).is_err() {
        return;
    }
    if pv == punkobj && writable(punkobj as usize, size_of::<usize>()) {
        (punkobj as *mut usize).write_unaligned(0);
    }
    call_free_buffer(free_fn, pv);
}

/// Frees each row's `lpProps` in reverse order and then frees `lprows` via
/// `punkobj->punkinst->lpfFreeBuffer` (`UNKOBJ_FreeRows@8`, ord 159).
pub(crate) unsafe extern "win64" fn UNKOBJ_FreeRows(punkobj: LPVOID, lprows: *mut SRowSet) {
    if lprows.is_null() || punkobj.is_null() {
        return;
    }
    if !readable(lprows as usize, 8) {
        return;
    }
    let c_rows = (lprows as *const u32).read_unaligned() as usize;
    let Some(total_bytes) = c_rows
        .checked_mul(size_of::<SRow>())
        .and_then(|n| n.checked_add(8))
    else {
        return;
    };
    if c_rows > 1_048_576 || !readable(lprows as usize, total_bytes) {
        return;
    }

    // Snapshot all pointers before a callback can rewrite or release the rows.
    let mut seen = std::collections::HashSet::new();
    let mut props = Vec::new();
    if seen.try_reserve(c_rows).is_err() || props.try_reserve(c_rows).is_err() {
        return;
    }
    for idx in (0..c_rows).rev() {
        let lp_props_addr = (lprows as usize) + 8 + idx * size_of::<SRow>() + 8;
        let lp_props = (lp_props_addr as *const LPVOID).read_unaligned();
        if lp_props.is_null() {
            continue;
        }
        if lp_props == punkobj || ranges_overlap(lp_props as usize, 1, lprows as usize, total_bytes)
            || !seen.insert(lp_props)
        {
            return;
        }
        props.push(lp_props);
    }
    for lp_props in props {
        let Ok(free_fn) = read_unkinst_field(punkobj, UNKINST_FREE_OFF) else {
            return;
        };
        let free_fn = free_fn as LPVOID;
        if check_callback(free_fn, MAPIFreeBuffer as *const ()).is_err() {
            return;
        }
        call_free_buffer(free_fn, lp_props);
    }

    let Ok(free_fn) = read_unkinst_field(punkobj, UNKINST_FREE_OFF) else {
        return;
    };
    let free_fn = free_fn as LPVOID;
    if check_callback(free_fn, MAPIFreeBuffer as *const ()).is_err() {
        return;
    }
    if (lprows as LPVOID) == punkobj && writable(punkobj as usize, size_of::<usize>()) {
        (punkobj as *mut usize).write_unaligned(0);
    }
    call_free_buffer(free_fn, lprows as LPVOID);
}

/// Allocates `cb` bytes from `punkobj->hHeap` (lazily initialized to the
/// process heap at `punkobj + 0x58`). `cb == 0` writes NULL and succeeds
/// (`UNKOBJ_ScCOAllocate@12`, ord 160).
pub(crate) unsafe extern "win64" fn UNKOBJ_ScCOAllocate(
    punkobj: LPVOID,
    cb: ULONG,
    lppv: *mut LPVOID,
) -> SCODE {
    if lppv.is_null() || !writable(lppv as usize, size_of::<LPVOID>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    if cb == 0 {
        if punkobj.is_null()
            || (punkobj as usize)
                .checked_add(UNKOBJ_HEAP_OFF)
                .is_none_or(|a| !readable(a, size_of::<HANDLE>()))
        {
            write_null_out(lppv);
            return MAPI_E_INVALID_PARAMETER;
        }
        write_null_out(lppv);
        return S_OK;
    }
    let heap = match ensure_co_heap(punkobj) {
        Ok(h) => h,
        Err(sc) => {
            write_null_out(lppv);
            return sc;
        }
    };
    let p = HeapAlloc(heap, 0, cb as usize);
    ptr::write_unaligned(lppv, p);
    if p.is_null() {
        MAPI_E_NOT_ENOUGH_MEMORY
    } else {
        S_OK
    }
}

/// Allocates (when `*lppv == NULL`) or reallocates `*lppv` to `cb` bytes on
/// `punkobj->hHeap`. Preserves `*lppv` on allocation failure
/// (`UNKOBJ_ScCOReallocate@12`, ord 161).
pub(crate) unsafe extern "win64" fn UNKOBJ_ScCOReallocate(
    punkobj: LPVOID,
    cb: ULONG,
    lppv: *mut LPVOID,
) -> SCODE {
    if lppv.is_null()
        || !readable(lppv as usize, size_of::<LPVOID>())
        || !writable(lppv as usize, size_of::<LPVOID>())
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    let heap = match ensure_co_heap(punkobj) {
        Ok(h) => h,
        Err(sc) => return sc,
    };
    let old = ptr::read_unaligned(lppv);
    let new_p = if old.is_null() {
        HeapAlloc(heap, 0, cb as usize)
    } else {
        HeapReAlloc(heap, 0, old, cb as usize)
    };
    if new_p.is_null() {
        MAPI_E_NOT_ENOUGH_MEMORY
    } else {
        ptr::write_unaligned(lppv, new_p);
        S_OK
    }
}

/// Frees `pv` on `punkobj->hHeap` (`UNKOBJ_COFree@8`, ord 162).
pub(crate) unsafe extern "win64" fn UNKOBJ_COFree(punkobj: LPVOID, pv: LPVOID) {
    if pv.is_null() || punkobj.is_null() {
        return;
    }
    let Some(field) = (punkobj as usize).checked_add(UNKOBJ_HEAP_OFF) else {
        return;
    };
    if !readable(field, size_of::<HANDLE>()) {
        return;
    }
    let heap = (field as *const HANDLE).read_unaligned();
    if !heap.is_null() {
        HeapFree(heap, 0, pv);
    }
}

/// Allocates a `cb`-byte buffer via `UNKOBJ_ScAllocate` and loads string
/// resource `ids` from `punkobj->punkinst->hInst` (`LoadStringW` when
/// `MAPI_UNICODE` is set, else `LoadStringA`), bounded to the allocated byte
/// capacity (`UNKOBJ_ScSzFromIdsAlloc@20`, ord 163).
pub(crate) unsafe extern "win64" fn UNKOBJ_ScSzFromIdsAlloc(
    punkobj: LPVOID,
    ids: ULONG,
    ul_flags: ULONG,
    cb: ULONG,
    lppsz: *mut LPVOID,
) -> SCODE {
    if lppsz.is_null() || !writable(lppsz as usize, size_of::<LPVOID>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let unicode = (ul_flags & MAPI_UNICODE) != 0;
    if cb == 0 || cb > i32::MAX as u32 || (unicode && cb < 2) {
        write_null_out(lppsz);
        return MAPI_E_INVALID_PARAMETER;
    }
    let alloc_fn = match read_unkinst_field(punkobj, UNKINST_ALLOC_OFF) {
        Ok(p) => p as LPVOID,
        Err(sc) => {
            write_null_out(lppsz);
            return sc;
        }
    };
    if read_unkinst_field(punkobj, UNKINST_HINST_OFF).is_err() {
        write_null_out(lppsz);
        return MAPI_E_INVALID_PARAMETER;
    }
    if let Err(sc) = check_callback(alloc_fn, MAPIAllocateBuffer as *const ()) {
        write_null_out(lppsz);
        return sc;
    }

    let sc = call_allocate_buffer(alloc_fn, cb, lppsz);
    if sc < 0 {
        return sc;
    }
    if !readable(lppsz as usize, size_of::<LPVOID>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let buf = ptr::read_unaligned(lppsz);
    if buf.is_null() || !writable(buf as usize, cb as usize) {
        return MAPI_E_NOT_ENOUGH_MEMORY;
    }
    let h_inst = match read_unkinst_field(punkobj, UNKINST_HINST_OFF) {
        Ok(h) => h as HINSTANCE,
        Err(sc) => return sc,
    };

    if unicode {
        let cap = (cb / 2) as i32;
        LoadStringW(h_inst, ids, buf.cast(), cap);
    } else {
        let cap = cb as i32;
        LoadStringA(h_inst, ids, buf.cast(), cap);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{HeapCreate, HeapDestroy, HeapSize};

    #[repr(C)]
    struct TestUnkInst {
        alloc: LPVOID,
        alloc_more: LPVOID,
        free: LPVOID,
        malloc: LPVOID,
        hinst: HINSTANCE,
    }

    #[repr(C)]
    struct TestUnkObj {
        vtbl: usize,
        header: [u8; 0x40],
        punkinst: *mut TestUnkInst,
        reserved: usize,
        h_heap: HANDLE,
    }
    const _: () = assert!(std::mem::offset_of!(TestUnkObj, punkinst) == 0x48);
    const _: () = assert!(std::mem::offset_of!(TestUnkObj, h_heap) == 0x58);
    const _: () = assert!(std::mem::offset_of!(TestUnkInst, alloc) == 0x00);
    const _: () = assert!(std::mem::offset_of!(TestUnkInst, alloc_more) == 0x08);
    const _: () = assert!(std::mem::offset_of!(TestUnkInst, free) == 0x10);
    const _: () = assert!(std::mem::offset_of!(TestUnkInst, hinst) == 0x20);

    // Minimal in-memory PE32+ image containing an RT_STRING block (block 1 = IDs 0..15).
    #[repr(align(4))]
    struct StringResourcePe([u8; 4096]);

    impl StringResourcePe {
        fn new(entries: &[(usize, &str)]) -> Self {
            const ROOT: usize = 0x200;
            const TAG: u32 = 0x8000_0000;
            let mut img = Self([0u8; 4096]);
            img.u16(0, 0x5A4D); // MZ
            img.u32(0x3C, 0x80);
            img.u32(0x80, 0x4550); // PE\0\0
            img.u16(0x80 + 20, 240);
            let opt = 0x80 + 24;
            img.u16(opt, 0x20B);
            img.u32(opt + 56, 4096); // SizeOfImage
            img.u32(opt + 108, 16); // NumberOfRvaAndSizes
            img.u32(opt + 128, ROOT as u32); // Resource Directory RVA
            img.u32(opt + 132, 0x200); // Resource Directory Size

            // Level 0 (type): RT_STRING (6) -> Level 1 at ROOT + 0x20
            img.u16(ROOT + 14, 1);
            img.u32(ROOT + 16, 6);
            img.u32(ROOT + 20, TAG | 0x20);

            // Level 1 (name): block 1 (IDs 0..=15) -> Level 2 at ROOT + 0x40
            img.u16(ROOT + 0x20 + 14, 1);
            img.u32(ROOT + 0x20 + 16, 1);
            img.u32(ROOT + 0x20 + 20, TAG | 0x40);

            // Level 2 (lang): 0x0409 -> DataEntry at ROOT + 0x60
            img.u16(ROOT + 0x40 + 14, 1);
            img.u32(ROOT + 0x40 + 16, 0x0409);
            img.u32(ROOT + 0x40 + 20, 0x60);

            // Build 16 length-prefixed UTF-16 entries at RVA 0x600.
            let mut cursor = 0x600usize;
            for slot in 0..16usize {
                if let Some((_, text)) = entries.iter().find(|(id, _)| *id == slot) {
                    let units: Vec<u16> = text.encode_utf16().collect();
                    img.u16(cursor, units.len() as u16);
                    cursor += 2;
                    for u in units {
                        img.u16(cursor, u);
                        cursor += 2;
                    }
                } else {
                    img.u16(cursor, 0);
                    cursor += 2;
                }
            }
            img.u32(ROOT + 0x60, 0x600);
            img.u32(ROOT + 0x64, (cursor - 0x600) as u32);
            img
        }

        fn u16(&mut self, off: usize, v: u16) {
            self.0[off..off + 2].copy_from_slice(&v.to_le_bytes());
        }

        fn u32(&mut self, off: usize, v: u32) {
            self.0[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }

        fn hinstance(&mut self) -> HINSTANCE {
            self.0.as_mut_ptr().cast()
        }
    }

    #[test]
    fn exports_wired_in_mapi32_and_mapistub() {
        let slots: &[(u16, &str, *const ())] = &[
            (127, "FtDivFtBogus@20", FtDivFtBogus as *const ()),
            (156, "UNKOBJ_ScAllocate@12", UNKOBJ_ScAllocate as *const ()),
            (157, "UNKOBJ_ScAllocateMore@16", UNKOBJ_ScAllocateMore as *const ()),
            (158, "UNKOBJ_Free@8", UNKOBJ_Free as *const ()),
            (159, "UNKOBJ_FreeRows@8", UNKOBJ_FreeRows as *const ()),
            (160, "UNKOBJ_ScCOAllocate@12", UNKOBJ_ScCOAllocate as *const ()),
            (161, "UNKOBJ_ScCOReallocate@12", UNKOBJ_ScCOReallocate as *const ()),
            (162, "UNKOBJ_COFree@8", UNKOBJ_COFree as *const ()),
            (163, "UNKOBJ_ScSzFromIdsAlloc@20", UNKOBJ_ScSzFromIdsAlloc as *const ()),
            (204, "EncodeID@12", EncodeID as *const ()),
            (205, "FDecodeID@12", FDecodeID as *const ()),
            (206, "CchOfEncoding@4", CchOfEncoding as *const ()),
        ];
        for &(ord, name, expected) in slots {
            for dll in ["mapi32.dll", "mapistub.dll"] {
                assert_eq!(crate::lookup(dll, name), Some(expected), "{dll}!{name}");
                assert_eq!(
                    crate::lookup_ordinal(dll, ord),
                    Some(expected),
                    "{dll}!#{ord}"
                );
            }
        }
    }

    #[test]
    fn encode_decode_and_cch_match_retail_uuencode() {
        unsafe {
            assert_eq!(CchOfEncoding(0), 2);
            assert_eq!(CchOfEncoding(1), 4);
            assert_eq!(CchOfEncoding(2), 5);
            assert_eq!(CchOfEncoding(3), 6);
            assert_eq!(CchOfEncoding(45), 63);
            assert_eq!(CchOfEncoding(46), 65);

            // Single zero byte uses backtick (` = 0x60) for 0 values.
            let zero = [0u8];
            let mut enc_zero = [0xAAu8; 8];
            EncodeID(zero.as_ptr(), 1, enc_zero.as_mut_ptr());
            assert_eq!(&enc_zero[..4], b"!``\0");

            // Known 3-byte vector [0xFF, 0xAB, 0xCD] -> "#_ZO-\0".
            let sample = [0xFFu8, 0xAB, 0xCD];
            let mut enc3 = [0xAAu8; 8];
            EncodeID(sample.as_ptr(), 3, enc3.as_mut_ptr());
            assert_eq!(&enc3[..6], b"#_ZO-\0");

            // Round-trip across boundary lengths and all 256 byte values, using
            // unaligned pointers.
            for len in [0usize, 1, 2, 3, 4, 44, 45, 46, 89, 90, 91, 256] {
                let mut src_raw = vec![0x55u8; len + 3];
                for i in 0..len {
                    src_raw[1 + i] = (i & 0xFF) as u8;
                }
                let cch = CchOfEncoding(len as ULONG) as usize;
                let mut enc_raw = vec![0xCCu8; cch + 4];
                EncodeID(src_raw.as_ptr().add(1), len as ULONG, enc_raw.as_mut_ptr().add(1));

                let slen = cstr_len(enc_raw.as_ptr().add(1));
                assert!(slen + 1 <= cch, "len={len} slen={slen} cch={cch}");

                let max_dec = CbOfEncoded(enc_raw.as_ptr().add(1)) as usize;
                assert!(max_dec >= len);

                let mut dec_raw = vec![0xDDu8; len + 4];
                let mut cb_buf = [0xEEu8; 8];
                let cb_ptr = cb_buf.as_mut_ptr().add(1).cast::<ULONG>();
                let ok = FDecodeID(
                    enc_raw.as_ptr().add(1),
                    if len == 0 { ptr::null_mut() } else { dec_raw.as_mut_ptr().add(1) },
                    cb_ptr,
                );
                assert_eq!(ok, TRUE, "len={len}");
                assert_eq!(ptr::read_unaligned(cb_ptr) as usize, len);
                assert_eq!(&dec_raw[1..1 + len], &src_raw[1..1 + len]);
            }

            // Overlapping in-place EncodeID and FDecodeID round-trip cleanly.
            let mut overlap = [0u8; 64];
            overlap[..12].copy_from_slice(b"MAPI-Overlap");
            EncodeID(overlap.as_ptr(), 12, overlap.as_mut_ptr());
            let mut cb_in_place: ULONG = 0;
            assert_eq!(
                FDecodeID(overlap.as_ptr(), overlap.as_mut_ptr(), &mut cb_in_place),
                TRUE
            );
            assert_eq!(cb_in_place, 12);
            assert_eq!(&overlap[..12], b"MAPI-Overlap");

            // Reject invalid characters and truncated chunks without corrupting output.
            let mut out = [0x77u8; 16];
            let mut cb_out: ULONG = 99;
            assert_eq!(FDecodeID(b"!\x7F`\0".as_ptr(), out.as_mut_ptr(), &mut cb_out), FALSE);
            assert_eq!(cb_out, 0);
            assert_eq!(out[0], 0x77);
            assert_eq!(FDecodeID(b"!\x01`\0".as_ptr(), out.as_mut_ptr(), &mut cb_out), FALSE);
            assert_eq!(FDecodeID(b"#AB\0".as_ptr(), out.as_mut_ptr(), &mut cb_out), FALSE);
            assert_eq!(FDecodeID(ptr::null(), out.as_mut_ptr(), &mut cb_out), FALSE);
            assert_eq!(FDecodeID(b"!``\0".as_ptr(), ptr::null_mut(), &mut cb_out), FALSE);
        }
    }

    #[test]
    fn ft_div_ft_bogus_matches_retail_fixed_point_math() {
        unsafe {
            // Divide FILETIME ticks by 10_000_000 using precomputed reciprocal
            // ceil(2^87 / 10_000_000) = 0xD6BF_94D5_E57A_42BD, shift = 23.
            let recip = 0xD6BF_94D5_E57A_42BDu64 as LONGLONG;
            let ticks = (10_000u64 * 10_000_000u64) as LONGLONG;
            assert_eq!(FtDivFtBogus(ticks, recip, 23), 10_000);
            // Upper garbage bits in the 8-bit shift register are ignored.
            assert_eq!(FtDivFtBogus(ticks, recip, 0xCAFE_FF00 | 23), 10_000);

            // Carry propagation through all four 32x32 partial products.
            let all_ones = u64::MAX as LONGLONG;
            // (2^64 - 1)^2 >> 64 = 2^64 - 2 = 0xFFFF_FFFF_FFFF_FFFE; >> 1 = 0x7FFF_FFFF_FFFF_FFFF.
            assert_eq!(
                FtDivFtBogus(all_ones, all_ones, 1) as u64,
                0x7FFF_FFFF_FFFF_FFFFu64
            );
            // shift == 0 reproduces retail 32-bit x86/x64 (hi << (32 & 31)) | lo.
            let hi_only = (1u64 << 63) as LONGLONG;
            let two_pow_33 = (1u64 << 33) as LONGLONG;
            // upper = (2^63 * 2^33) >> 64 = 2^32 (hi=1, lo=0); shift=0 -> hi=1, lo=1.
            assert_eq!(
                FtDivFtBogus(hi_only, two_pow_33, 0) as u64,
                (1u64 << 32) | 1
            );
        }
    }

    #[test]
    fn unkobj_mapi_and_co_allocators_and_free_rows() {
        unsafe {
            let mut inst = TestUnkInst {
                alloc: MAPIAllocateBuffer as *const () as LPVOID,
                alloc_more: MAPIAllocateMore as *const () as LPVOID,
                free: MAPIFreeBuffer as *const () as LPVOID,
                malloc: ptr::null_mut(),
                hinst: ptr::null_mut(),
            };
            let mut obj = TestUnkObj {
                vtbl: 0xDEAD_BEEF,
                header: [0; 0x40],
                punkinst: &raw mut inst,
                reserved: 0,
                h_heap: ptr::null_mut(),
            };
            let obj_ptr = (&raw mut obj).cast::<c_void>();

            // UNKOBJ_ScAllocate + UNKOBJ_ScAllocateMore (linked + NULL-orig fallback).
            let mut base: LPVOID = ptr::null_mut();
            let mut child: LPVOID = ptr::null_mut();
            let mut standalone: LPVOID = ptr::null_mut();
            assert_eq!(UNKOBJ_ScAllocate(obj_ptr, 64, &mut base), S_OK);
            assert!(!base.is_null());
            assert_eq!(UNKOBJ_ScAllocateMore(obj_ptr, 32, base, &mut child), S_OK);
            assert!(!child.is_null());
            assert_eq!(
                UNKOBJ_ScAllocateMore(obj_ptr, 24, ptr::null_mut(), &mut standalone),
                S_OK
            );
            assert!(!standalone.is_null());
            UNKOBJ_Free(obj_ptr, base);
            UNKOBJ_Free(obj_ptr, standalone);
            UNKOBJ_Free(obj_ptr, ptr::null_mut());

            // Self-free clears lpVtbl (+0x00) before calling lpfFreeBuffer.
            static SELF_VTBL_AT_FREE: AtomicUsize = AtomicUsize::new(usize::MAX);
            unsafe extern "win64" fn inspect_self_free(
                p: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
            ) -> u64 {
                SELF_VTBL_AT_FREE.store((p as *const usize).read_unaligned(), Ordering::SeqCst);
                0
            }
            let saved_free = inst.free;
            inst.free = inspect_self_free as *const () as LPVOID;
            obj.vtbl = 0x1234_5678;
            UNKOBJ_Free(obj_ptr, obj_ptr);
            assert_eq!(obj.vtbl, 0);
            assert_eq!(SELF_VTBL_AT_FREE.load(Ordering::SeqCst), 0);
            inst.free = saved_free;

            // UNKOBJ_FreeRows revalidates lpfFreeBuffer before every row; a
            // callback that poisons inst.free to non-executable stack data
            // stops subsequent dispatches safely.
            static POISON_CALLS: AtomicUsize = AtomicUsize::new(0);
            static POISON_INST: AtomicUsize = AtomicUsize::new(0);
            static POISON_BAD_FN: AtomicUsize = AtomicUsize::new(0);
            unsafe extern "win64" fn poison_on_first_free(
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
                _: u64,
            ) -> u64 {
                POISON_CALLS.fetch_add(1, Ordering::SeqCst);
                let inst_p = POISON_INST.load(Ordering::SeqCst) as *mut TestUnkInst;
                let bad_fn = POISON_BAD_FN.load(Ordering::SeqCst) as LPVOID;
                (*inst_p).free = bad_fn;
                0
            }
            let stack_trap = [0x90u8; 16];
            POISON_CALLS.store(0, Ordering::SeqCst);
            POISON_INST.store(&raw mut inst as usize, Ordering::SeqCst);
            POISON_BAD_FN.store(stack_trap.as_ptr() as usize, Ordering::SeqCst);
            inst.free = poison_on_first_free as *const () as LPVOID;
            std::hint::black_box(&inst);
            let mut fake_rows = [0u8; 8 + 2 * size_of::<SRow>()];
            fake_rows[0..4].copy_from_slice(&2u32.to_le_bytes());
            let mut dummy0 = 1u64;
            let mut dummy1 = 2u64;
            ((fake_rows.as_mut_ptr() as usize + 8 + 8) as *mut LPVOID)
                .write_unaligned((&mut dummy0 as *mut u64).cast());
            ((fake_rows.as_mut_ptr() as usize + 8 + size_of::<SRow>() + 8) as *mut LPVOID)
                .write_unaligned((&mut dummy1 as *mut u64).cast());
            let first = (fake_rows.as_mut_ptr().add(16)).cast::<LPVOID>();
            first.write_unaligned((&raw mut dummy1).cast());
            UNKOBJ_FreeRows(obj_ptr, fake_rows.as_mut_ptr().cast());
            assert_eq!(POISON_CALLS.load(Ordering::SeqCst), 0);
            first.write_unaligned((&raw mut dummy0).cast());
            UNKOBJ_FreeRows(obj_ptr, fake_rows.as_mut_ptr().cast());
            assert_eq!(POISON_CALLS.load(Ordering::SeqCst), 1);
            inst.free = saved_free;
            std::hint::black_box(&inst);

            // UNKOBJ_FreeRows frees every row's lpProps and then the rowset itself.
            let mut rowset_mem: LPVOID = ptr::null_mut();
            let rowset_bytes = 8 + 2 * size_of::<SRow>();
            assert_eq!(
                UNKOBJ_ScAllocate(obj_ptr, rowset_bytes as ULONG, &mut rowset_mem),
                S_OK
            );
            let mut p0: LPVOID = ptr::null_mut();
            assert_eq!(UNKOBJ_ScAllocate(obj_ptr, 24, &mut p0), S_OK);
            (rowset_mem as *mut u32).write_unaligned(2);
            ((rowset_mem as usize + 8 + 8) as *mut LPVOID).write_unaligned(p0);
            ((rowset_mem as usize + 8 + size_of::<SRow>() + 8) as *mut LPVOID)
                .write_unaligned(ptr::null_mut());
            UNKOBJ_FreeRows(obj_ptr, rowset_mem.cast());

            // UNKOBJ_ScCOAllocate / ScCOReallocate / COFree on lazy process heap.
            let mut co: LPVOID = 0x1234 as LPVOID;
            assert_eq!(UNKOBJ_ScCOAllocate(obj_ptr, 0, &mut co), S_OK);
            assert!(co.is_null());
            assert!(obj.h_heap.is_null());

            assert_eq!(UNKOBJ_ScCOAllocate(obj_ptr, 16, &mut co), S_OK);
            assert!(!co.is_null());
            assert!(!obj.h_heap.is_null());
            ptr::copy_nonoverlapping(b"0123456789ABCDEF".as_ptr(), co.cast::<u8>(), 16);

            assert_eq!(UNKOBJ_ScCOReallocate(obj_ptr, 48, &mut co), S_OK);
            assert!(!co.is_null());
            assert_eq!(
                std::slice::from_raw_parts(co.cast::<u8>(), 16),
                b"0123456789ABCDEF"
            );
            // Failed reallocate preserves *lppv.
            let saved_heap = obj.h_heap;
            let saved_co = co;
            obj.h_heap = 0xDEAD_0000usize as HANDLE;
            std::hint::black_box(&obj);
            assert_eq!(
                UNKOBJ_ScCOReallocate(obj_ptr, 64, &mut co),
                MAPI_E_NOT_ENOUGH_MEMORY
            );
            assert_eq!(co, saved_co);
            obj.h_heap = saved_heap;
            std::hint::black_box(&obj);
            UNKOBJ_COFree(obj_ptr, co);

            // UNKOBJ_ScCOReallocate with *lppv == NULL allocates on custom heap.
            let priv_heap = HeapCreate(0, 0, 0);
            assert!(!priv_heap.is_null());
            obj.h_heap = priv_heap;
            std::hint::black_box(&obj);
            let mut co2: LPVOID = ptr::null_mut();
            assert_eq!(UNKOBJ_ScCOReallocate(obj_ptr, 32, &mut co2), S_OK);
            assert!(!co2.is_null());
            assert_eq!(HeapSize(priv_heap, 0, co2), 32);
            UNKOBJ_COFree(obj_ptr, co2);
            assert_eq!(HeapDestroy(priv_heap), TRUE);

            // Invalid callback pointer is rejected without invoking it.
            let stack_data = [0x90u8; 16];
            inst.alloc = stack_data.as_ptr() as LPVOID;
            std::hint::black_box(&inst);
            let mut bad: LPVOID = 0x1111 as LPVOID;
            assert_eq!(
                UNKOBJ_ScAllocate(obj_ptr, 16, &mut bad),
                MAPI_E_INVALID_PARAMETER
            );
            assert!(bad.is_null());
        }
    }

    #[test]
    fn unkobj_sz_from_ids_alloc_loads_ansi_and_unicode_resources() {
        unsafe {
            let mut pe = StringResourcePe::new(&[(3, "Hello MAPI"), (7, "Wide\u{00E9}Text")]);
            let mut inst = TestUnkInst {
                alloc: MAPIAllocateBuffer as *const () as LPVOID,
                alloc_more: MAPIAllocateMore as *const () as LPVOID,
                free: MAPIFreeBuffer as *const () as LPVOID,
                malloc: ptr::null_mut(),
                hinst: pe.hinstance(),
            };
            let mut obj = TestUnkObj {
                vtbl: 0,
                header: [0; 0x40],
                punkinst: &mut inst,
                reserved: 0,
                h_heap: ptr::null_mut(),
            };
            let obj_ptr = (&mut obj as *mut TestUnkObj).cast::<c_void>();

            // ANSI load.
            let mut ansi_out: LPVOID = ptr::null_mut();
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 3, 0, 32, &mut ansi_out),
                S_OK
            );
            assert!(!ansi_out.is_null());
            let ansi_len = cstr_len(ansi_out.cast());
            assert_eq!(
                std::slice::from_raw_parts(ansi_out.cast::<u8>(), ansi_len),
                b"Hello MAPI"
            );
            UNKOBJ_Free(obj_ptr, ansi_out);

            // Unicode load (cb in bytes -> bounded to cb / 2 WCHARs).
            let mut wide_out: LPVOID = ptr::null_mut();
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 7, MAPI_UNICODE, 64, &mut wide_out),
                S_OK
            );
            assert!(!wide_out.is_null());
            let wide_len = wstr_len(wide_out.cast());
            let expected: Vec<u16> = "Wide\u{00E9}Text".encode_utf16().collect();
            assert_eq!(
                std::slice::from_raw_parts(wide_out.cast::<u16>(), wide_len),
                expected.as_slice()
            );
            UNKOBJ_Free(obj_ptr, wide_out);

            // Small byte budget truncates cleanly without overflowing.
            let mut trunc_out: LPVOID = ptr::null_mut();
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 3, MAPI_UNICODE, 8, &mut trunc_out),
                S_OK
            );
            assert_eq!(wstr_len(trunc_out.cast()), 3);
            let trunc: Vec<u16> = "Hel".encode_utf16().collect();
            assert_eq!(
                std::slice::from_raw_parts(trunc_out.cast::<u16>(), 3),
                trunc.as_slice()
            );
            UNKOBJ_Free(obj_ptr, trunc_out);

            // Missing resource ID yields empty NUL-terminated string and S_OK.
            let mut miss_out: LPVOID = ptr::null_mut();
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 12, 0, 16, &mut miss_out),
                S_OK
            );
            assert_eq!(ptr::read_unaligned(miss_out.cast::<u8>()), 0);
            UNKOBJ_Free(obj_ptr, miss_out);

            // Zero / undersized budgets fail cleanly with MAPI_E_INVALID_PARAMETER.
            let mut bad_out: LPVOID = 0x2222 as LPVOID;
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 3, 0, 0, &mut bad_out),
                MAPI_E_INVALID_PARAMETER
            );
            assert!(bad_out.is_null());
            assert_eq!(
                UNKOBJ_ScSzFromIdsAlloc(obj_ptr, 3, MAPI_UNICODE, 1, &mut bad_out),
                MAPI_E_INVALID_PARAMETER
            );
            assert!(bad_out.is_null());
        }
    }
}
