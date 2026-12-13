//! OLE storage user marshal callbacks. Adapted from Wine 12.0-rc2
//! dlls/ole32/{usrmarshal.c,tests/usrmarshal.c,ole2.c,ole32.spec},
//! dlls/combase/usrmarshal.c and include/{objidl.idl,rpcndr.h}.
//! Copyright 2005 Robert Shearman and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Interface media use checked local COM records. Never translate a wire ID
//! directly to an address. A release owner is independent of a stream or
//! storage reference. File-backed media require a separate ownership
//! contract because ReleaseStgMedium can delete the file.

use super::{
    CoTaskMemAlloc, CoTaskMemFree, GMEM_MOVEABLE, TYMED_FILE, TYMED_HGLOBAL, TYMED_ISTORAGE,
    TYMED_ISTREAM, TYMED_NULL,
};
use crate::com::{com_call_release, Guid, IID_IStream, IID_IUnknown};
use crate::kernel32::memory::{
    is_global_handle, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::misc::combase::bitmap::{bitmap_free, bitmap_marshal, bitmap_size, bitmap_unmarshal};
use crate::misc::combase::interface::{validate_release, Incoming, Outgoing, WDTP_BYTES};
use crate::misc::combase::malloc;
use crate::misc::coml2::IID_IStorage;
use crate::misc::gdi32::{
    enhanced_metafile_bits, metafile_bits, validated_emf_len, DeleteEnhMetaFile, DeleteMetaFile,
    SetEnhMetaFileBits, SetMetaFileBitsEx,
};
use crate::misc::oleaut32::marshal::{
    buffer_limit, check, WireResult, BAD_STUB, CANNOT_SUPPORT, INVALID_BOUND, LIMIT, OUT_OF_MEMORY,
};
use crate::misc::rpcrt4::{
    builtin_thunk, guest_callback, NdrGetUserMarshalInfo, NdrOleAllocate, NdrOleFree,
};
use crate::types::HANDLE;
use std::ptr::{self, null_mut};

const MSHCTX_INPROC: u16 = 3;
const WDT_INPROC64_CALL: u32 = 0x5074_6457;
const WDT_REMOTE_CALL: u32 = 0x5274_6457;
const INVALID_TAG: u32 = 1733;
const DV_E_TYMED: u32 = 0x8004_0069;
const TYMED_GDI: u32 = 16;
const TYMED_MFPICT: u32 = 32;
const TYMED_ENHMF: u32 = 64;

fn sized(start: u32, bytes: usize) -> WireResult<u32> {
    start
        .checked_next_multiple_of(4)
        .and_then(|n| n.checked_add(u32::try_from(bytes).ok()?))
        .ok_or(INVALID_BOUND)
}

fn bounded(p: *const u8, bytes: usize, available: usize, write: bool) -> WireResult<()> {
    if bytes > available {
        return Err(INVALID_BOUND);
    }
    check(p, bytes, write)
}

// Win64 marshals both SNB and STGMEDIUM on a DWORD boundary. Payloads
// follow immediately, without rounding up the final position.
unsafe fn window(
    flags: *const u32,
    buffer: *mut u8,
    limit: usize,
    write: bool,
) -> WireResult<(*mut u8, usize)> {
    if limit == 0 {
        return Err(INVALID_BOUND);
    }
    let cap = buffer_limit(flags, buffer, write)?.min(limit);
    let pad = buffer.align_offset(4);
    let available = cap.checked_sub(pad).ok_or(INVALID_BOUND)?;
    Ok((buffer.wrapping_add(pad), available))
}

fn scratch(bytes: usize) -> WireResult<Vec<u8>> {
    if bytes > LIMIT {
        return Err(INVALID_BOUND);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(bytes).map_err(|_| OUT_OF_MEMORY)?;
    data.resize(bytes, 0);
    Ok(data)
}

// Read at most a page at a time. A terminator at the end of a committed
// page must be sufficient, even when the following page is protected.
unsafe fn name_units(name: *const u16, maximum: usize) -> WireResult<usize> {
    if name.is_null() {
        return Err(BAD_STUB);
    }
    let cap = maximum.min(malloc::extent(name.cast_mut().cast()).unwrap_or(LIMIT) / 2);
    let mut pos = 0;
    while pos < cap {
        let p = name.wrapping_add(pos);
        let count = ((4096 - (p as usize & 4095)) / 2).max(1).min(cap - pos);
        check(p.cast(), 2 * count, false)?;
        for i in 0..count {
            if p.add(i).read_unaligned() == 0 {
                return Ok(pos + i + 1);
            }
        }
        pos += count;
    }
    Err(INVALID_BOUND)
}

// SNB is a null-terminated vector of OLECHAR pointers. Its serialized
// representation contains only counters and concatenated UTF-16 names.
type Snb = *mut *mut u16;

unsafe fn names(slot: *const Snb, copy: bool) -> WireResult<(usize, Vec<u8>)> {
    check(slot.cast(), 8, false)?;
    let list = slot.read_unaligned();
    let mut bytes = 12usize;
    let mut count = 0usize;
    let mut wire = scratch(if copy { 12 } else { 0 })?;
    if !list.is_null() {
        let extent = malloc::extent(list.cast()).unwrap_or(LIMIT).min(LIMIT) / 8;
        loop {
            if count >= extent {
                return Err(INVALID_BOUND);
            }
            let entry = list.wrapping_add(count);
            check(entry.cast(), 8, false)?;
            let name = entry.read_unaligned();
            if name.is_null() {
                break;
            }
            let size = 2 * name_units(name, (LIMIT - bytes) / 2)?;
            count += 1;
            // Bound the decoded vector as well as the wire payload.
            if bytes + size - 12 + 8 * (count + 1) > LIMIT {
                return Err(INVALID_BOUND);
            }
            if copy {
                wire.try_reserve(size).map_err(|_| OUT_OF_MEMORY)?;
                wire.resize(bytes + size, 0);
                ptr::copy_nonoverlapping(name.cast(), wire.as_mut_ptr().add(bytes), size);
            }
            bytes += size;
        }
    }
    if copy {
        let units = ((bytes - 12) / 2) as u32;
        wire.as_mut_ptr()
            .cast::<[u32; 3]>()
            .write_unaligned([units, count as u32, units]);
    }
    Ok((bytes, wire))
}

unsafe fn marshal_names(
    flags: *const u32,
    buffer: *mut u8,
    limit: usize,
    slot: *const Snb,
) -> WireResult<*mut u8> {
    let (p, available) = window(flags, buffer, limit, true)?;
    let (bytes, wire) = names(slot, true)?;
    bounded(p, bytes, available, true)?;
    ptr::copy_nonoverlapping(wire.as_ptr(), p, bytes);
    Ok(p.add(bytes))
}

// Use the stub's real allocator pair. A standalone ULONG is sufficient to
// measure/encode names, but cannot authorize an allocation or a free.
#[derive(PartialEq, Eq)]
struct Allocator {
    alloc: usize,
    free: usize,
}

impl Allocator {
    unsafe fn get(flags: *const u32, allocating: bool) -> WireResult<Self> {
        let mut info = [0u64; 11];
        check(flags.cast(), 32, false)?;
        if NdrGetUserMarshalInfo(flags, 1, info.as_mut_ptr().cast()) != 0 {
            return Err(BAD_STUB);
        }
        let mut result = Self {
            alloc: info[3] as usize,
            free: info[4] as usize,
        };
        // A stub descriptor can contain a synthetic GetProcAddress result.
        // Normalize only exact, registered allocator thunks. Never call the
        // thunk itself as an arbitrary guest callback.
        if allocating && !result.native_alloc() && !guest_callback(result.alloc) {
            if !Self::builtin(result.alloc, "NdrOleAllocate", "CoTaskMemAlloc") {
                return Err(BAD_STUB);
            }
            result.alloc = NdrOleAllocate as *const () as usize;
        }
        if !result.native_free() && !guest_callback(result.free) {
            if !Self::builtin(result.free, "NdrOleFree", "CoTaskMemFree") {
                return Err(BAD_STUB);
            }
            result.free = NdrOleFree as *const () as usize;
        }
        Ok(result)
    }

    fn builtin(target: usize, ndr: &str, task: &str) -> bool {
        target != 0
            && (builtin_thunk("rpcrt4.dll", ndr) == Some(target)
                || builtin_thunk("ole32.dll", task) == Some(target)
                || builtin_thunk("combase.dll", task) == Some(target))
    }

    fn native_alloc(&self) -> bool {
        self.alloc == NdrOleAllocate as *const () as usize
            || self.alloc == CoTaskMemAlloc as *const () as usize
            || self.alloc == crate::misc::combase::CoTaskMemAlloc as *const () as usize
    }

    fn native_free(&self) -> bool {
        self.free == NdrOleFree as *const () as usize
            || self.free == CoTaskMemFree as *const () as usize
            || self.free == crate::misc::combase::CoTaskMemFree as *const () as usize
    }

    unsafe fn allocate(
        &self,
        size: usize,
        slot: *mut Snb,
        old: Snb,
        protected: &[(usize, usize)],
    ) -> WireResult<Snb> {
        let block = if self.native_alloc() {
            CoTaskMemAlloc(size).cast::<*mut u16>()
        } else {
            crate::call_guest8(self.alloc, size as u64, 0, 0, 0, 0, 0, 0, 0) as Snb
        };
        self.accept(block, size, slot, old, protected)
    }

    unsafe fn accept(
        &self,
        block: Snb,
        size: usize,
        slot: *mut Snb,
        old: Snb,
        protected: &[(usize, usize)],
    ) -> WireResult<Snb> {
        if block.is_null() {
            return Err(OUT_OF_MEMORY);
        }
        let owned = malloc::owns(block.cast());
        if self.native_free() && !owned {
            return Err(BAD_STUB);
        }
        // A custom allocator can reenter this proxy. A result overlapping
        // the output slot or an installed list is never ours to free.
        let overlaps = |p: usize, len: usize| {
            (block as usize) < p.saturating_add(len) && p < (block as usize).saturating_add(size)
        };
        let aliases = |list: Snb| {
            !list.is_null() && overlaps(list as usize, malloc::extent(list.cast()).unwrap_or(8))
        };
        if overlaps(slot as usize, 8)
            || aliases(old)
            || protected.iter().any(|&(p, len)| overlaps(p, len))
        {
            return Err(BAD_STUB);
        }
        let current = check(slot.cast(), 8, true).map(|_| slot.read_unaligned());
        if current.is_ok_and(aliases) {
            return Err(BAD_STUB);
        }
        if let Err(code) = check(block.cast(), size, true) {
            if owned {
                self.release(block)?;
            }
            return Err(code);
        }
        if current != Ok(old) || (!old.is_null() && self.can_free(old).is_err()) {
            self.release(block)?;
            return Err(BAD_STUB);
        }
        Ok(block)
    }

    unsafe fn can_free(&self, block: Snb) -> WireResult<()> {
        if self.native_free() && !malloc::owns(block.cast()) {
            return Err(BAD_STUB);
        }
        check(block.cast(), 8, false)
    }

    unsafe fn release(&self, block: Snb) -> WireResult<()> {
        if self.native_free() {
            CoTaskMemFree(block.cast());
        } else {
            // An allocator may unload or invalidate a companion callback.
            if !guest_callback(self.free) {
                return Err(BAD_STUB);
            }
            crate::call_guest8(self.free, block as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        Ok(())
    }
}

unsafe fn free_names(flags: *const u32, slot: *mut Snb) -> WireResult<()> {
    check(slot.cast(), 8, true)?;
    let old = slot.read_unaligned();
    if !old.is_null() {
        let allocator = Allocator::get(flags, false)?;
        allocator.can_free(old)?;
        // Detach before a guest callback can reenter.
        slot.write_unaligned(null_mut());
        allocator.release(old)?;
    }
    Ok(())
}

unsafe fn unmarshal_names(
    flags: *const u32,
    buffer: *mut u8,
    limit: usize,
    slot: *mut Snb,
) -> WireResult<*mut u8> {
    check(slot.cast(), 8, true)?;
    let (p, available) = window(flags, buffer, limit, false)?;
    bounded(p, 12, available, false)?;
    let [units, count, repeated] = p.cast::<[u32; 3]>().read_unaligned();
    if repeated != units || count > units || (units == 0) != (count == 0) {
        return Err(INVALID_BOUND);
    }
    let bytes = units as usize * 2;
    let pointers = 8 * (count as usize + 1);
    if bytes + pointers > LIMIT {
        return Err(INVALID_BOUND);
    }
    bounded(p, 12 + bytes, available, false)?;
    let end = p.add(12 + bytes);
    if units == 0 {
        free_names(flags, slot)?;
        return Ok(end);
    }

    // Snapshot before invoking the allocator. The callback may update the
    // source bytes or reenter the same proxy. All NULs belong to the list.
    let mut data = scratch(bytes)?;
    ptr::copy_nonoverlapping(p.add(12), data.as_mut_ptr(), bytes);
    if !data.ends_with(&[0, 0])
        || data.chunks_exact(2).filter(|pair| *pair == [0, 0]).count() != count as usize
    {
        return Err(BAD_STUB);
    }
    let allocator = Allocator::get(flags, true)?;
    let old = slot.read_unaligned();
    if !old.is_null() {
        allocator.can_free(old)?;
    }
    let protected = [
        (buffer as usize, end as usize - buffer as usize),
        (flags as usize, 32),
        // The checked callback's pStubMsg. Protect its Win64 fields through
        // pRpcChannelBuffer, as read by NdrGetUserMarshalInfo.
        (flags.add(2).cast::<usize>().read_unaligned(), 232),
    ];
    let block = allocator.allocate(pointers + bytes, slot, old, &protected)?;
    // Do not publish into a changed RPC window or leave a list to be
    // released through a different allocator after callback reentry.
    let live = (|| {
        let (_, remaining) = window(flags, buffer, limit, false)?;
        bounded(p, 12 + bytes, remaining, false)?;
        if Allocator::get(flags, true)? != allocator {
            return Err(BAD_STUB);
        }
        Ok(())
    })();
    if let Err(code) = live {
        allocator.release(block)?;
        return Err(code);
    }
    let text = block.cast::<u8>().add(pointers);
    ptr::copy_nonoverlapping(data.as_ptr(), text, bytes);
    let mut index = 0usize;
    let mut offset = 0usize;
    for (i, pair) in data.chunks_exact(2).enumerate() {
        if pair == [0, 0] {
            block.add(index).write_unaligned(text.add(offset).cast());
            index += 1;
            offset = (i + 1) * 2;
        }
    }
    block.add(index).write_unaligned(null_mut());
    slot.write_unaligned(block);
    if !old.is_null() {
        allocator.release(old)?;
    }
    Ok(end)
}

// Checked helpers let a containing STGMEDIUM own the RPC error dispatch.
// The nested HGLOBAL payload starts on a DWORD boundary. Its remote form
// is a copy, while its in-process form borrows a live Win64 handle.
pub(crate) unsafe fn global_size(flags: u32, value: usize) -> WireResult<usize> {
    let handle = value as HANDLE;
    if !handle.is_null() && !is_global_handle(handle) {
        return Err(BAD_STUB);
    }
    if flags as u16 == MSHCTX_INPROC {
        Ok(12)
    } else if handle.is_null() {
        Ok(8)
    } else {
        GlobalSize(handle)
            .checked_add(20)
            .filter(|&n| n <= LIMIT)
            .ok_or(INVALID_BOUND)
    }
}

pub(crate) unsafe fn global_marshal(
    flags: u32,
    buffer: *mut u8,
    limit: usize,
    value: usize,
) -> WireResult<usize> {
    let bytes = global_size(flags, value)?;
    bounded(buffer, bytes, limit, true)?;
    if flags as u16 == MSHCTX_INPROC {
        buffer.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
        buffer.add(4).cast::<usize>().write_unaligned(value);
        return Ok(bytes);
    }
    if value == 0 {
        buffer
            .cast::<[u32; 2]>()
            .write_unaligned([WDT_REMOTE_CALL, 0]);
        return Ok(bytes);
    }
    let handle = value as HANDLE;
    let len = bytes - 20;
    if len != 0 {
        let data = GlobalLock(handle);
        if data.is_null() {
            return Err(BAD_STUB);
        }
        let readable = check(data.cast(), len, false);
        if readable.is_ok() {
            ptr::copy(data.cast::<u8>(), buffer.add(20), len);
        }
        GlobalUnlock(handle);
        readable?;
    }
    let id = (value as u32).max(1);
    buffer
        .cast::<[u32; 5]>()
        .write_unaligned([WDT_REMOTE_CALL, id, len as u32, id, len as u32]);
    Ok(bytes)
}

pub(crate) unsafe fn global_wire_size(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<usize> {
    bounded(buffer, 8, limit, false)?;
    let [tag, id] = buffer.cast::<[u32; 2]>().read_unaligned();
    if flags as u16 == MSHCTX_INPROC {
        if tag != WDT_INPROC64_CALL {
            return Err(INVALID_TAG);
        }
        bounded(buffer, 12, limit, false)?;
        let value = buffer.add(4).cast::<usize>().read_unaligned();
        if value != 0 && !is_global_handle(value as HANDLE) {
            return Err(BAD_STUB);
        }
        return Ok(12);
    }
    if tag != WDT_REMOTE_CALL {
        return Err(INVALID_TAG);
    }
    if id == 0 {
        return Ok(8);
    }
    bounded(buffer, 20, limit, false)?;
    let [count, id_copy, count_copy] = buffer.add(8).cast::<[u32; 3]>().read_unaligned();
    if id != id_copy || count != count_copy {
        return Err(BAD_STUB);
    }
    let len = count as usize;
    bounded(buffer, 20 + len, limit, false)?;
    Ok(20 + len)
}

pub(crate) unsafe fn global_unmarshal(
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<(usize, usize)> {
    let bytes = global_wire_size(flags, buffer, limit)?;
    if flags as u16 == MSHCTX_INPROC {
        return Ok((bytes, buffer.add(4).cast::<usize>().read_unaligned()));
    }
    if bytes == 8 {
        return Ok((bytes, 0));
    }
    let len = bytes - 20;
    let copy = GlobalAlloc(GMEM_MOVEABLE, len);
    if copy.is_null() {
        return Err(OUT_OF_MEMORY);
    }
    if len != 0 {
        let data = GlobalLock(copy);
        if data.is_null() {
            GlobalFree(copy);
            return Err(OUT_OF_MEMORY);
        }
        ptr::copy_nonoverlapping(buffer.add(20), data.cast::<u8>(), len);
        GlobalUnlock(copy);
    }
    Ok((20 + len, copy as usize))
}

pub(crate) unsafe fn global_free(flags: u32, value: usize) -> WireResult<()> {
    if value != 0 && flags as u16 != MSHCTX_INPROC {
        let handle = value as HANDLE;
        if !is_global_handle(handle) || !GlobalFree(handle).is_null() {
            return Err(BAD_STUB);
        }
    }
    Ok(())
}

// On Win64 a METAFILEPICT occupies 24 bytes, including four bytes of
// padding before the HMETAFILE. The wire form omits this padding.
const PICT_SIZE: usize = 24;
const USER_TAG: u32 = u32::from_le_bytes(*b"User");

pub(in crate::misc) unsafe fn read_metafile_pict(value: usize) -> WireResult<([i32; 3], usize)> {
    let h = value as HANDLE;
    if !is_global_handle(h) || GlobalSize(h) < PICT_SIZE {
        return Err(BAD_STUB);
    }
    let p = GlobalLock(h).cast::<u8>();
    if p.is_null() {
        return Err(BAD_STUB);
    }
    let fields = check(p, PICT_SIZE, false).map(|()| {
        (
            p.cast::<[i32; 3]>().read_unaligned(),
            p.add(16).cast::<usize>().read_unaligned(),
        )
    });
    GlobalUnlock(h);
    let (metrics, file) = fields?;
    if file != 0 && metafile_bits(file).is_none() {
        return Err(BAD_STUB);
    }
    Ok((metrics, file))
}

unsafe fn create_metafile(bits: &[u8]) -> WireResult<usize> {
    // GDI accepts trailing bytes. A length-delimited NDR payload must
    // describe exactly one METAHEADER and its complete record sequence.
    let words = bits.get(6..10).ok_or(BAD_STUB)?;
    if (u32::from_le_bytes(words.try_into().unwrap()) as usize) * 2 != bits.len() {
        return Err(BAD_STUB);
    }
    let len = u32::try_from(bits.len()).map_err(|_| INVALID_BOUND)?;
    let file = SetMetaFileBitsEx(len, bits.as_ptr());
    if file != 0 {
        Ok(file)
    } else if crate::teb::last_error() == crate::types::err::ERROR_NOT_ENOUGH_MEMORY {
        Err(OUT_OF_MEMORY)
    } else {
        Err(BAD_STUB)
    }
}

/// Create independently owned handles for an embedded picture. A null
/// nested HMETAFILE is represented by an empty slice.
pub(in crate::misc) unsafe fn create_metafile_pict(
    metrics: [i32; 3],
    bits: &[u8],
) -> WireResult<usize> {
    let file = if bits.is_empty() {
        0
    } else {
        create_metafile(bits)?
    };
    let h = GlobalAlloc(GMEM_MOVEABLE, PICT_SIZE);
    if !h.is_null() {
        let p = GlobalLock(h).cast::<u8>();
        if !p.is_null() {
            p.cast::<[i32; 3]>().write_unaligned(metrics);
            p.add(12).cast::<u32>().write_unaligned(0);
            p.add(16).cast::<usize>().write_unaligned(file);
            GlobalUnlock(h);
            return Ok(h as usize);
        }
        GlobalFree(h);
    }
    if file != 0 {
        DeleteMetaFile(file);
    }
    Err(OUT_OF_MEMORY)
}

pub(in crate::misc) unsafe fn free_metafile_pict(value: usize) -> WireResult<()> {
    if value == 0 {
        return Ok(());
    }
    let (_, file) = read_metafile_pict(value)?;
    // A pointer to a movable block's data may lock successfully but cannot
    // be freed. Do not delete its nested metafile if the outer free fails.
    if !GlobalFree(value as HANDLE).is_null() || (file != 0 && DeleteMetaFile(file) == 0) {
        return Err(BAD_STUB);
    }
    Ok(())
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum MetafileKind {
    Classic,
    Picture,
    Enhanced,
}

// A picture prefixes its nested HMETAFILE with its own two-word header,
// three signed dimensions and the user-marshaled pointer prefix. Capture
// all fields and the immutable GDI snapshot before touching the buffer.
unsafe fn encode_metafile(
    kind: MetafileKind,
    flags: u32,
    dst: Option<(*mut u8, usize)>,
    value: usize,
) -> WireResult<usize> {
    let (metrics, file) = if kind == MetafileKind::Picture && value != 0 {
        let (metrics, file) = read_metafile_pict(value)?;
        (Some(metrics), file)
    } else {
        (None, value)
    };
    let (classic, enhanced);
    let bits: Option<&[u8]> = if file == 0 {
        None
    } else if kind == MetafileKind::Enhanced {
        enhanced = enhanced_metafile_bits(file).ok_or(BAD_STUB)?;
        Some(&enhanced)
    } else {
        classic = metafile_bits(file).ok_or(BAD_STUB)?;
        Some(&classic)
    };
    let borrowed = flags as u16 == MSHCTX_INPROC;
    let bytes = if borrowed {
        12
    } else {
        let prefix = if metrics.is_some() { 24 } else { 0 };
        prefix + bits.as_ref().map_or(8, |data| 16 + data.len())
    };
    if bytes > LIMIT {
        return Err(INVALID_BOUND);
    }
    let Some((mut p, limit)) = dst else {
        return Ok(bytes);
    };
    bounded(p, bytes, limit, true)?;
    if borrowed {
        p.cast::<u32>().write_unaligned(WDT_INPROC64_CALL);
        p.add(4).cast::<usize>().write_unaligned(value);
        return Ok(bytes);
    }
    if let Some(metrics) = metrics {
        p.cast::<[u32; 2]>()
            .write_unaligned([WDT_REMOTE_CALL, (value as u32).max(1)]);
        p.add(8).cast::<[i32; 3]>().write_unaligned(metrics);
        p.add(20).cast::<u32>().write_unaligned(USER_TAG);
        p = p.add(24);
    }
    if let Some(bits) = bits {
        let count = bits.len() as u32;
        p.cast::<[u32; 4]>()
            .write_unaligned([WDT_REMOTE_CALL, (file as u32).max(1), count, count]);
        ptr::copy(bits.as_ptr(), p.add(16), bits.len());
    } else {
        p.cast::<[u32; 2]>().write_unaligned([WDT_REMOTE_CALL, 0]);
    }
    Ok(bytes)
}

pub(crate) unsafe fn metafile_size(
    kind: MetafileKind,
    flags: u32,
    value: usize,
) -> WireResult<usize> {
    encode_metafile(kind, flags, None, value)
}

pub(crate) unsafe fn metafile_marshal(
    kind: MetafileKind,
    flags: u32,
    buffer: *mut u8,
    limit: usize,
    value: usize,
) -> WireResult<usize> {
    encode_metafile(kind, flags, Some((buffer, limit)), value)
}

pub(crate) unsafe fn metafile_wire_size(
    kind: MetafileKind,
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<usize> {
    bounded(buffer, 8, limit, false)?;
    let [tag, id] = buffer.cast::<[u32; 2]>().read_unaligned();
    if flags as u16 == MSHCTX_INPROC {
        if tag != WDT_INPROC64_CALL {
            return Err(INVALID_TAG);
        }
        bounded(buffer, 12, limit, false)?;
        let handle = buffer.add(4).cast::<usize>().read_unaligned();
        return metafile_size(kind, flags, handle);
    }
    if tag != WDT_REMOTE_CALL {
        return Err(INVALID_TAG);
    }
    if id == 0 {
        return Ok(8);
    }
    let offset = if kind == MetafileKind::Picture {
        bounded(buffer, 32, limit, false)?;
        let [prefix, nested_tag, nested_id] = buffer.add(20).cast::<[u32; 3]>().read_unaligned();
        if prefix != USER_TAG || nested_tag != WDT_REMOTE_CALL {
            return Err(INVALID_TAG);
        }
        if nested_id == 0 {
            return Ok(32);
        }
        24
    } else {
        0
    };
    bounded(buffer, offset + 16, limit, false)?;
    let [bytes, duplicate] = buffer.add(offset + 8).cast::<[u32; 2]>().read_unaligned();
    if bytes != duplicate || bytes == 0 {
        return Err(BAD_STUB);
    }
    let len = bytes as usize;
    let total = offset + 16 + len;
    bounded(buffer, total, limit, false)?;
    let bits = std::slice::from_raw_parts(buffer.add(offset + 16), len);
    if kind == MetafileKind::Enhanced {
        if validated_emf_len(bits).ok() != Some(len) {
            return Err(BAD_STUB);
        }
    } else if !bits.starts_with(&[1, 0, 9, 0, 0, 3])
        || crate::misc::gdiplus::validated_wmf_len(bits) != Some(len)
    {
        return Err(BAD_STUB);
    }
    Ok(total)
}

pub(crate) unsafe fn metafile_unmarshal(
    kind: MetafileKind,
    flags: u32,
    buffer: *const u8,
    limit: usize,
) -> WireResult<(usize, usize)> {
    let total = metafile_wire_size(kind, flags, buffer, limit)?;
    let handle = if flags as u16 == MSHCTX_INPROC {
        buffer.add(4).cast::<usize>().read_unaligned()
    } else if total == 8 {
        0
    } else if kind == MetafileKind::Picture {
        let metrics = buffer.add(8).cast::<[i32; 3]>().read_unaligned();
        let bits = if total == 32 {
            &[]
        } else {
            std::slice::from_raw_parts(buffer.add(40), total - 40)
        };
        create_metafile_pict(metrics, bits)?
    } else if kind == MetafileKind::Enhanced {
        let file = SetEnhMetaFileBits((total - 16) as u32, buffer.add(16));
        if file == 0 {
            return Err(
                if crate::teb::last_error() == crate::types::err::ERROR_NOT_ENOUGH_MEMORY {
                    OUT_OF_MEMORY
                } else {
                    BAD_STUB
                },
            );
        }
        file
    } else {
        create_metafile(std::slice::from_raw_parts(buffer.add(16), total - 16))?
    };
    Ok((total, handle))
}

pub(crate) unsafe fn metafile_free(kind: MetafileKind, flags: u32, value: usize) -> WireResult<()> {
    if value == 0 || flags as u16 == MSHCTX_INPROC {
        return Ok(());
    }
    if kind == MetafileKind::Picture {
        free_metafile_pict(value)
    } else if match kind {
        MetafileKind::Enhanced => DeleteEnhMetaFile(value),
        _ => DeleteMetaFile(value),
    } != 0
    {
        Ok(())
    } else {
        Err(BAD_STUB)
    }
}

unsafe fn context(flags: *const u32) -> WireResult<u32> {
    check(flags.cast(), 4, false)?;
    Ok(flags.read_unaligned())
}

fn unsupported_medium(tymed: u32, reason: &str) -> u32 {
    log::warn!("STGMEDIUM_User* rejected tymed={tymed:#x}, {reason}");
    CANNOT_SUPPORT
}

fn header_size(tymed: u32) -> WireResult<usize> {
    match tymed {
        TYMED_NULL => Ok(8),
        TYMED_FILE => Err(unsupported_medium(
            tymed,
            "file ownership cannot be transferred safely",
        )),
        TYMED_HGLOBAL | TYMED_ISTREAM | TYMED_ISTORAGE | TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF => {
            Ok(12)
        }
        _ => Err(DV_E_TYMED),
    }
}

fn storage_interface(tymed: u32) -> Option<Guid> {
    match tymed {
        TYMED_ISTREAM => Some(IID_IStream),
        TYMED_ISTORAGE => Some(IID_IStorage),
        _ => None,
    }
}

#[derive(PartialEq, Eq)]
struct Medium {
    tymed: u32,
    value: usize,
    release: usize,
}

impl Medium {
    unsafe fn read(medium: *const u8) -> WireResult<Self> {
        check(medium, 24, false)?;
        let tymed = medium.cast::<u32>().read_unaligned();
        header_size(tymed)?;
        Ok(Self {
            tymed,
            value: if tymed == TYMED_NULL {
                0
            } else {
                medium.add(8).cast::<usize>().read_unaligned()
            },
            release: medium.add(16).cast::<usize>().read_unaligned(),
        })
    }

    unsafe fn payload_bytes(&self, flags: u32) -> WireResult<usize> {
        if self.release != 0
            && self.value != 0
            && matches!(
                self.tymed,
                TYMED_HGLOBAL | TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF
            )
            && flags as u16 != MSHCTX_INPROC
        {
            return Err(unsupported_medium(
                self.tymed,
                "a remote copy cannot share its source release owner",
            ));
        }
        match self.tymed {
            _ if self.value == 0 => Ok(0),
            TYMED_HGLOBAL => global_size(flags, self.value),
            TYMED_GDI => bitmap_size(flags, self.value),
            TYMED_MFPICT => metafile_size(MetafileKind::Picture, flags, self.value),
            TYMED_ENHMF => metafile_size(MetafileKind::Enhanced, flags, self.value),
            TYMED_ISTREAM | TYMED_ISTORAGE => Ok(WDTP_BYTES),
            _ => Err(unsupported_medium(self.tymed, "unsupported handle payload")),
        }
    }

    unsafe fn size(&self, flags: u32) -> WireResult<usize> {
        let total = header_size(self.tymed)? + self.payload_bytes(flags)? + self.release_bytes();
        if total > LIMIT {
            Err(INVALID_BOUND)
        } else {
            Ok(total)
        }
    }

    fn release_bytes(&self) -> usize {
        if self.release == 0 {
            0
        } else {
            WDTP_BYTES
        }
    }

    fn queue(
        &self,
        medium: *const u8,
        outgoing: &mut Outgoing,
        content: *mut u8,
        owner: *mut u8,
    ) -> WireResult<()> {
        if let Some(iid) = storage_interface(self.tymed).filter(|_| self.value != 0) {
            outgoing.queue_source(self.value as *mut _, iid, content, medium.wrapping_add(8))?;
        }
        if self.release != 0 {
            outgoing.queue_source(
                self.release as *mut _,
                IID_IUnknown,
                owner,
                medium.wrapping_add(16),
            )?;
        }
        Ok(())
    }

    unsafe fn release_handle(&self, flags: u32) -> WireResult<()> {
        match self.tymed {
            _ if self.value == 0 => Ok(()),
            TYMED_HGLOBAL | TYMED_GDI | TYMED_MFPICT | TYMED_ENHMF if self.release != 0 => Ok(()),
            TYMED_HGLOBAL => global_free(flags, self.value),
            TYMED_GDI => bitmap_free(flags, self.value),
            TYMED_MFPICT => metafile_free(MetafileKind::Picture, flags, self.value),
            TYMED_ENHMF => metafile_free(MetafileKind::Enhanced, flags, self.value),
            _ => Err(unsupported_medium(self.tymed, "unsupported handle payload")),
        }
    }
}

unsafe fn size_medium(flags: *const u32, start: u32, medium: *const u8) -> WireResult<u32> {
    let src = Medium::read(medium)?;
    let total = sized(start, src.size(context(flags)?)?)?;
    let mut outgoing = Outgoing::default();
    src.queue(medium, &mut outgoing, null_mut(), null_mut())?;
    outgoing.prepare(flags)?;
    if Medium::read(medium)? != src {
        return Err(BAD_STUB);
    }
    Ok(total)
}

unsafe fn marshal_medium(
    callback: *const u32,
    buffer: *mut u8,
    limit: usize,
    medium: *const u8,
) -> WireResult<*mut u8> {
    let (p, available) = window(callback, buffer, limit, true)?;
    let flags = context(callback)?;
    let src = Medium::read(medium)?;
    let bytes = src.size(flags)?;
    bounded(p, bytes, available, true)?;
    let mut wire = scratch(bytes)?;
    let at = wire.as_mut_ptr();
    let header = header_size(src.tymed)?;
    let content = at.add(header);
    let payload = bytes - header - src.release_bytes();
    at.cast::<u32>().write_unaligned(src.tymed);
    at.add(header - 4)
        .cast::<u32>()
        .write_unaligned(u32::from(src.release != 0));
    if src.value != 0 {
        at.add(4)
            .cast::<u32>()
            .write_unaligned(if storage_interface(src.tymed).is_some() {
                1
            } else {
                (src.value as u32).max(1)
            });
        let used = match src.tymed {
            TYMED_HGLOBAL => global_marshal(flags, content, payload, src.value)?,
            TYMED_GDI => bitmap_marshal(flags, content, payload, src.value)?,
            TYMED_MFPICT => {
                metafile_marshal(MetafileKind::Picture, flags, content, payload, src.value)?
            }
            TYMED_ENHMF => {
                metafile_marshal(MetafileKind::Enhanced, flags, content, payload, src.value)?
            }
            TYMED_ISTREAM | TYMED_ISTORAGE => WDTP_BYTES,
            _ => return Err(unsupported_medium(src.tymed, "unsupported handle payload")),
        };
        if used != payload {
            return Err(INVALID_BOUND);
        }
    }
    if src.release != 0 || (src.value != 0 && storage_interface(src.tymed).is_some()) {
        // Every accepted form preceding an owner is DWORD-aligned. Stage
        // both interface references before publishing either one.
        let mut outgoing = Outgoing::default();
        src.queue(medium, &mut outgoing, content, content.add(payload))?;
        outgoing.prepare(callback)?;
        let (_, remaining) = window(callback, buffer, limit, true)?;
        bounded(p, bytes, remaining, true)?;
        if context(callback)? != flags || Medium::read(medium)? != src || src.size(flags)? != bytes
        {
            return Err(BAD_STUB);
        }
        outgoing.publish()?;
    }
    ptr::copy_nonoverlapping(at, p, bytes);
    Ok(p.add(bytes))
}

// Handle copies belong to the temporary until the complete envelope has
// been validated. Its release operation is a no-op for borrowed handles.
struct PendingHandle {
    flags: u32,
    medium: Medium,
}

impl Drop for PendingHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = self.medium.release_handle(self.flags);
        }
    }
}

unsafe fn unmarshal_medium(
    callback: *const u32,
    buffer: *mut u8,
    limit: usize,
    medium: *mut u8,
) -> WireResult<*mut u8> {
    check(medium, 24, true)?;
    let (p, available) = window(callback, buffer, limit, false)?;
    let flags = context(callback)?;
    bounded(p, 8, available, false)?;
    let tymed = p.cast::<u32>().read_unaligned();
    let header = header_size(tymed)?;
    bounded(p, header, available, false)?;
    let present = tymed != TYMED_NULL && p.add(4).cast::<u32>().read_unaligned() != 0;
    let replace_owner = p.add(header - 4).cast::<u32>().read_unaligned() != 0;
    let iid = storage_interface(tymed);
    let old = Medium::read(medium)?;
    if old.value != 0 && (iid.is_none() || old.tymed != tymed) {
        return Err(unsupported_medium(
            tymed,
            "occupied destination cannot be replaced safely",
        ));
    }
    if present
        && iid.is_none()
        && (replace_owner || old.release != 0)
        && flags as u16 != MSHCTX_INPROC
    {
        return Err(unsupported_medium(
            tymed,
            "a remote copy cannot share its source release owner",
        ));
    }
    validate_release(old.value as *mut _)?;
    validate_release(old.release as *mut _)?;

    let content = p.add(header);
    let remaining = available - header;
    let mut incoming = Incoming::default();
    let mut interface = None;
    let mut handle = PendingHandle {
        flags,
        medium: Medium {
            tymed,
            value: 0,
            release: 0,
        },
    };
    let used = if !present {
        0
    } else if let Some(iid) = iid {
        bounded(content, WDTP_BYTES, remaining, false)?;
        interface = Some(incoming.receive(callback, content, iid)?);
        WDTP_BYTES
    } else {
        let (used, value) = match tymed {
            TYMED_HGLOBAL => global_unmarshal(flags, content, remaining)?,
            TYMED_GDI => bitmap_unmarshal(flags, content, remaining)?,
            TYMED_MFPICT => metafile_unmarshal(MetafileKind::Picture, flags, content, remaining)?,
            TYMED_ENHMF => metafile_unmarshal(MetafileKind::Enhanced, flags, content, remaining)?,
            _ => return Err(unsupported_medium(tymed, "unsupported handle payload")),
        };
        if value == 0 {
            return Err(BAD_STUB);
        }
        handle.medium.value = value;
        used
    };
    let mut total = header + used;
    let owner = if replace_owner {
        total += WDTP_BYTES;
        // The first QueryInterface may have shrunk the RPC message.
        let (_, active) = window(callback, buffer, limit, false)?;
        bounded(p, total, active.min(available), false)?;
        Some(incoming.receive(callback, content.add(used), IID_IUnknown)?)
    } else {
        None
    };
    if owner.is_some() || interface.is_some() {
        let (_, active) = window(callback, buffer, limit, false)?;
        bounded(p, total, active, false)?;
        check(medium, 24, true)?;
        if context(callback)? != flags || Medium::read(medium)? != old {
            return Err(BAD_STUB);
        }
        if handle.medium.value != 0 && handle.medium.payload_bytes(flags)? != used {
            return Err(BAD_STUB);
        }
        incoming.validate()?;
    }
    let value = interface.map_or_else(
        || std::mem::take(&mut handle.medium.value),
        |p| p.into_raw() as usize,
    );
    // Wine preserves an existing pUnkForRelease for a null owner ID.
    let release = owner.map_or(old.release, |p| p.into_raw() as usize);
    medium.cast::<u32>().write_unaligned(tymed);
    medium.add(8).cast::<usize>().write_unaligned(value);
    medium.add(16).cast::<usize>().write_unaligned(release);
    incoming.commit();
    // The stream/storage and its optional owner are independent references.
    // Complete the state transition before callbacks can reenter.
    if old.value != 0 {
        com_call_release(old.value as *mut _);
    }
    if replace_owner && old.release != 0 {
        com_call_release(old.release as *mut _);
    }
    Ok(p.add(total))
}

unsafe fn free_medium(flags: *const u32, medium: *mut u8) -> WireResult<()> {
    check(medium, 24, true)?;
    let old = Medium::read(medium)?;
    let flags = context(flags)?;
    let interface = storage_interface(old.tymed).is_some() && old.value != 0;
    validate_release(old.release as *mut _)?;
    if interface {
        validate_release(old.value as *mut _)?;
    } else {
        old.release_handle(flags)?;
    }
    medium.cast::<u32>().write_unaligned(TYMED_NULL);
    medium.add(8).cast::<usize>().write_unaligned(0);
    medium.add(16).cast::<usize>().write_unaligned(0);
    if interface {
        com_call_release(old.value as *mut _);
    }
    if old.release != 0 {
        com_call_release(old.release as *mut _);
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum NdrStorageType {
    Snb,
    StgMedium,
    Metafile(MetafileKind),
}

impl NdrStorageType {
    const METAFILE: Self = Self::Metafile(MetafileKind::Classic);
    const METAFILE_PICT: Self = Self::Metafile(MetafileKind::Picture);
    const ENH_METAFILE: Self = Self::Metafile(MetafileKind::Enhanced);
}

// NdrUserMarshal owns the active guest callout for nested operations. The
// exclusive limit is a length during sizing and an address during transfers.
pub(crate) unsafe fn ndr_user_marshal(
    kind: NdrStorageType,
    op: u32,
    flags: *const u32,
    start: usize,
    limit: usize,
    memory: usize,
) -> WireResult<usize> {
    use NdrStorageType::{Metafile, Snb, StgMedium};
    let value = memory as *mut u8;
    let available = limit.checked_sub(start).ok_or(INVALID_BOUND)?;
    if op == 0 {
        let size = u32::try_from(start).map_err(|_| INVALID_BOUND)?;
        let end = match kind {
            Snb => sized(size, names(value.cast(), false)?.0)?,
            StgMedium => size_medium(flags, size, value)?,
            Metafile(kind) => {
                check(value, 8, false)?;
                let handle = value.cast::<usize>().read_unaligned();
                let ctx = context(flags)?;
                let bytes = metafile_size(kind, ctx, handle)?;
                sized(size, bytes)?
            }
        } as usize;
        return if end <= limit {
            Ok(end)
        } else {
            Err(INVALID_BOUND)
        };
    }
    let p = start as *mut u8;
    let end = match (kind, op) {
        (Snb, 1) => marshal_names(flags, p, available, value.cast())?,
        (Snb, 2) => unmarshal_names(flags, p, available, value.cast())?,
        (StgMedium, 1) => marshal_medium(flags, p, available, value)?,
        (StgMedium, 2) => unmarshal_medium(flags, p, available, value)?,
        (Metafile(kind), 1 | 2) => {
            check(value, 8, op == 2)?;
            let slot = value.cast::<usize>();
            let ctx = context(flags)?;
            let (at, remaining) = window(flags, p, available, op == 1)?;
            let bytes = if op == 1 {
                let handle = slot.read_unaligned();
                metafile_marshal(kind, ctx, at, remaining, handle)?
            } else {
                let (used, handle) = metafile_unmarshal(kind, ctx, at, remaining)?;
                slot.write_unaligned(handle);
                used
            };
            at.add(bytes)
        }
        (_, 3) => {
            if !value.is_null() {
                match kind {
                    Snb => free_names(flags, value.cast())?,
                    StgMedium => free_medium(flags, value)?,
                    Metafile(kind) => {
                        check(value, 8, false)?;
                        let handle = value.cast::<usize>().read_unaligned();
                        let ctx = context(flags)?;
                        metafile_free(kind, ctx, handle)?
                    }
                }
            }
            return Ok(0);
        }
        _ => return Err(BAD_STUB),
    };
    Ok(end as usize)
}

// Only the active guest export may raise an exception. Taking errors back
// through Result ensures all scratch allocations have been dropped first.
macro_rules! checked {
    ($entry:ident, $kind:ident, $op:literal, $flags:expr, $start:expr, $value:expr) => {{
        let start = $start as usize;
        match ndr_user_marshal(
            NdrStorageType::$kind,
            $op,
            $flags,
            start,
            usize::MAX,
            $value as usize,
        ) {
            Ok(value) => value,
            Err(code) => {
                crate::unwind::raise_export_exception(
                    $entry as *const () as usize,
                    "ole32.dll",
                    stringify!($entry),
                    code,
                    &[],
                );
                start
            }
        }
    }};
}

pub unsafe extern "win64" fn SNB_UserSize(
    flags: *const u32,
    start: u32,
    value: *const *mut *mut u16,
) -> u32 {
    checked!(SNB_UserSize, Snb, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn SNB_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const *mut *mut u16,
) -> *mut u8 {
    checked!(SNB_UserMarshal, Snb, 1, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn SNB_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut *mut *mut u16,
) -> *mut u8 {
    checked!(SNB_UserUnmarshal, Snb, 2, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn SNB_UserFree(flags: *const u32, value: *mut *mut *mut u16) {
    checked!(SNB_UserFree, Snb, 3, flags, 0, value);
}

pub unsafe extern "win64" fn STGMEDIUM_UserSize(
    flags: *const u32,
    start: u32,
    value: *const u8,
) -> u32 {
    checked!(STGMEDIUM_UserSize, StgMedium, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn STGMEDIUM_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const u8,
) -> *mut u8 {
    checked!(STGMEDIUM_UserMarshal, StgMedium, 1, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn STGMEDIUM_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut u8,
) -> *mut u8 {
    checked!(STGMEDIUM_UserUnmarshal, StgMedium, 2, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn STGMEDIUM_UserFree(flags: *const u32, value: *mut u8) {
    checked!(STGMEDIUM_UserFree, StgMedium, 3, flags, 0, value);
}

pub unsafe extern "win64" fn HENHMETAFILE_UserSize(
    flags: *const u32,
    start: u32,
    value: *const usize,
) -> u32 {
    checked!(HENHMETAFILE_UserSize, ENH_METAFILE, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn HENHMETAFILE_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const usize,
) -> *mut u8 {
    checked!(
        HENHMETAFILE_UserMarshal,
        ENH_METAFILE,
        1,
        flags,
        buffer,
        value
    ) as *mut u8
}

pub unsafe extern "win64" fn HENHMETAFILE_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut usize,
) -> *mut u8 {
    checked!(
        HENHMETAFILE_UserUnmarshal,
        ENH_METAFILE,
        2,
        flags,
        buffer,
        value
    ) as *mut u8
}

pub unsafe extern "win64" fn HENHMETAFILE_UserFree(flags: *const u32, value: *mut usize) {
    checked!(HENHMETAFILE_UserFree, ENH_METAFILE, 3, flags, 0, value);
}

pub unsafe extern "win64" fn HMETAFILE_UserSize(
    flags: *const u32,
    start: u32,
    value: *const usize,
) -> u32 {
    checked!(HMETAFILE_UserSize, METAFILE, 0, flags, start, value) as u32
}

pub unsafe extern "win64" fn HMETAFILE_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const usize,
) -> *mut u8 {
    checked!(HMETAFILE_UserMarshal, METAFILE, 1, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn HMETAFILE_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut usize,
) -> *mut u8 {
    checked!(HMETAFILE_UserUnmarshal, METAFILE, 2, flags, buffer, value) as *mut u8
}

pub unsafe extern "win64" fn HMETAFILE_UserFree(flags: *const u32, value: *mut usize) {
    checked!(HMETAFILE_UserFree, METAFILE, 3, flags, 0, value);
}

pub unsafe extern "win64" fn HMETAFILEPICT_UserSize(
    flags: *const u32,
    start: u32,
    value: *const usize,
) -> u32 {
    checked!(
        HMETAFILEPICT_UserSize,
        METAFILE_PICT,
        0,
        flags,
        start,
        value
    ) as u32
}

pub unsafe extern "win64" fn HMETAFILEPICT_UserMarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *const usize,
) -> *mut u8 {
    checked!(
        HMETAFILEPICT_UserMarshal,
        METAFILE_PICT,
        1,
        flags,
        buffer,
        value
    ) as *mut u8
}

pub unsafe extern "win64" fn HMETAFILEPICT_UserUnmarshal(
    flags: *const u32,
    buffer: *mut u8,
    value: *mut usize,
) -> *mut u8 {
    checked!(
        HMETAFILEPICT_UserUnmarshal,
        METAFILE_PICT,
        2,
        flags,
        buffer,
        value
    ) as *mut u8
}

pub unsafe extern "win64" fn HMETAFILEPICT_UserFree(flags: *const u32, value: *mut usize) {
    checked!(HMETAFILEPICT_UserFree, METAFILE_PICT, 3, flags, 0, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! bind {
        ($name:ident, $ty:ty) => {{
            let typed: $ty = $name;
            let entry = crate::lookup("ole32.dll", stringify!($name)).unwrap();
            assert_eq!(entry, typed as *const ());
            std::mem::transmute::<*const (), $ty>(entry)
        }};
    }

    fn callback(stub: &mut [usize; 40]) -> [usize; 6] {
        // USER_MARSHAL_CB and the allocator pair in MIDL_STUB_MESSAGE.
        stub[15] = NdrOleAllocate as *const () as usize;
        stub[16] = NdrOleFree as *const () as usize;
        [
            0x0010_0000,
            stub.as_mut_ptr() as usize,
            0,
            0x5553_5243,
            0,
            0,
        ]
    }

    #[test]
    fn snb_user_callbacks_use_one_contiguous_stub_allocation() {
        unsafe {
            let size = bind!(
                SNB_UserSize,
                unsafe extern "win64" fn(*const u32, u32, *const Snb) -> u32
            );
            let marshal = bind!(
                SNB_UserMarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *const Snb) -> *mut u8
            );
            let unmarshal = bind!(
                SNB_UserUnmarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut Snb) -> *mut u8
            );
            let free = bind!(SNB_UserFree, unsafe extern "win64" fn(*const u32, *mut Snb));

            let mut stub = [0; 40];
            let cb = callback(&mut stub);
            let flags = cb.as_ptr().cast::<u32>();
            let mut wire = [0xcccc_ccccu32; 14];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            let mut output = [0x36; 10];
            let slot = output.as_mut_ptr().add(1).cast::<Snb>();
            slot.write_unaligned(null_mut());

            let mut words = [0u8; 27];
            let text = words.as_mut_ptr().add(1).cast::<u16>();
            let expected = [115u16, 116, 114, 105, 110, 103, 49, 0, 115, 116, 114, 50, 0];
            text.cast::<[u16; 13]>().write_unaligned(expected);
            let mut table = [0u8; 25];
            let list = table.as_mut_ptr().add(1).cast::<*mut u16>();
            list.cast::<[*mut u16; 3]>()
                .write_unaligned([text, text.add(8), null_mut()]);
            assert_eq!(size(flags, 0, &list), 38);
            assert_eq!(size(flags, 1, &list), 42);
            assert_eq!(marshal(flags, p, &list), base.add(42));
            assert_eq!(wire[..4], [0xcccc_cccc, 13, 2, 13]);
            assert_eq!(base.add(16).cast::<[u16; 13]>().read_unaligned(), expected);
            assert_eq!(unmarshal(flags, p, slot), base.add(42));
            let names = slot.read_unaligned();
            assert_eq!(crate::heap::size(names.cast()), Some(50));
            assert_eq!(names.read_unaligned(), names.add(3).cast::<u16>());
            assert_eq!(
                names.add(1).read_unaligned(),
                names.add(3).cast::<u16>().add(8)
            );
            assert!(names.add(2).read_unaligned().is_null());
            assert_eq!(names.add(3).cast::<[u16; 13]>().read_unaligned(), expected);
            // Replacing with an empty list releases the old allocation.
            assert_eq!(size(flags, 3, &null_mut()), 16);
            assert_eq!(marshal(flags, p, &null_mut()), base.add(16));
            assert_eq!(wire[..4], [0xcccc_cccc, 0, 0, 0]);
            assert_eq!(unmarshal(flags, p, slot), base.add(16));
            assert!(slot.read_unaligned().is_null());
            // A list containing one empty name is not an empty list.
            wire[1..4].copy_from_slice(&[1, 1, 1]);
            base.add(16).cast::<u16>().write_unaligned(0);
            assert_eq!(unmarshal(flags, p, slot), base.add(18));
            let names = slot.read_unaligned();
            assert_eq!(crate::heap::size(names.cast()), Some(18));
            assert_eq!(names.read_unaligned().read_unaligned(), 0);
            assert!(names.add(1).read_unaligned().is_null());
            free(flags, slot);
            assert!(slot.read_unaligned().is_null());
            assert_eq!((output[0], output[9]), (0x36, 0x36));
        }
    }

    #[test]
    fn snb_bad_callbacks_and_unterminated_or_inconsistent_data_leave_output_intact() {
        unsafe {
            let mut stub = [0; 40];
            let cb = callback(&mut stub);
            let flags = cb.as_ptr().cast::<u32>();
            let mut wire = [2u32, 1, 2, 65];
            let p = wire.as_mut_ptr().cast::<u8>();
            let mut out = null_mut();
            assert_eq!(SNB_UserUnmarshal(&0, p, &mut out), p);
            assert!(out.is_null());
            assert_eq!(SNB_UserUnmarshal(flags, p, &mut out), p.add(16));
            let original = out;
            for (i, bad) in [(0, 3), (1, 0), (1, 2), (2, 1), (3, 0), (3, 0x0062_0061)] {
                let before = wire[i];
                wire[i] = bad;
                assert_eq!(SNB_UserUnmarshal(flags, p, &mut out), p);
                assert_eq!(out, original);
                assert_eq!(out.read_unaligned().read_unaligned(), 65);
                wire[i] = before;
            }
            stub[15] = 1;
            assert_eq!(SNB_UserUnmarshal(flags, p, &mut out), p);
            assert_eq!(out, original);
            stub[16] = 0;
            SNB_UserFree(flags, &mut out);
            assert_eq!(out, original);
            stub[16] = CoTaskMemFree as *const () as usize;
            assert_eq!(stub[15], 1);
            SNB_UserFree(flags, &mut out);
            assert!(out.is_null());
            assert_ne!(stub[16], 0);
            let mut bad: [*mut u16; 2] = [usize::MAX as *mut u16, null_mut()];
            let list = bad.as_mut_ptr();
            assert_eq!(SNB_UserSize(&0, 3, &list), 3);
            assert_eq!(SNB_UserMarshal(&0, p, &list), p);
            assert_eq!(wire, [2, 1, 2, 65]);
            assert_eq!(SNB_UserSize(&0, u32::MAX - 4, &null_mut()), u32::MAX - 4);
        }
    }

    #[test]
    fn snb_allocator_reentry_and_short_blocks_preserve_installed_lists() {
        unsafe {
            let allocator = Allocator {
                alloc: NdrOleAllocate as *const () as usize,
                free: NdrOleFree as *const () as usize,
            };
            let old = CoTaskMemAlloc(32).cast::<*mut u16>();
            let mut slot = old;
            assert!(!old.is_null());
            old.write_unaligned(null_mut());
            assert_eq!(
                allocator.accept(old, 24, &mut slot, old, &[]),
                Err(BAD_STUB)
            );
            let short = CoTaskMemAlloc(20).cast::<*mut u16>();
            assert_eq!(
                allocator.accept(short, 24, &mut slot, old, &[]),
                Err(INVALID_BOUND)
            );
            assert_eq!(slot, old);
            let changed = CoTaskMemAlloc(32).cast::<*mut u16>();
            assert!(!changed.is_null());
            changed.write_unaligned(null_mut());
            slot = changed;
            assert_eq!(
                allocator.accept(changed, 24, &mut slot, old, &[]),
                Err(BAD_STUB)
            );
            let unused = CoTaskMemAlloc(24).cast::<*mut u16>();
            assert_eq!(
                allocator.accept(unused, 24, &mut slot, old, &[]),
                Err(BAD_STUB)
            );
            assert_eq!(slot, changed);
            assert_eq!(crate::heap::size(changed.cast()), Some(32));
            assert_eq!(crate::heap::size(old.cast()), Some(32));
            let protected = CoTaskMemAlloc(32).cast::<*mut u16>();
            assert!(!protected.is_null());
            assert_eq!(
                allocator.accept(
                    protected,
                    24,
                    &mut slot,
                    changed,
                    &[(protected as usize + 8, 16)]
                ),
                Err(BAD_STUB)
            );
            assert_eq!(malloc::extent(protected.cast()), Some(32));
            allocator.release(protected).unwrap();
            allocator.release(changed).unwrap();
            allocator.release(old).unwrap();
        }
    }

    unsafe fn medium(storage: &mut [u8; 26], tymed: u32, value: usize) -> *mut u8 {
        let p = storage.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(tymed);
        p.add(8).cast::<[usize; 2]>().write_unaligned([value, 0]);
        p
    }

    // A META_SETWINDOWORG followed by META_EOF. Ends on a WORD but not a
    // DWORD boundary, so cursor checks also detect unwanted final padding.
    const WMF: [u8; 34] = [
        1, 0, 9, 0, 0, 3, 17, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 5, 0, 0, 0, 11, 2, 4, 0, 6, 0, 3, 0,
        0, 0, 0, 0,
    ];
    const MAP: [i32; 3] = [7, -234, 563];

    fn empty_emf() -> [u32; 32] {
        let mut data = [0; 32];
        data[..2].copy_from_slice(&[1, 108]);
        data[10..15].copy_from_slice(&[0x464d_4520, 0x10000, 128, 2, 1]);
        data[27..].copy_from_slice(&[14, 20, 0, 16, 20]);
        data
    }

    #[test]
    fn enhanced_metafile_checked_wire_and_independent_handle_lifetimes() {
        unsafe {
            let bits = empty_emf();
            let source = SetEnhMetaFileBits(128, bits.as_ptr().cast());
            assert_ne!(source, 0);
            assert_eq!(
                metafile_size(MetafileKind::Classic, 2, source),
                Err(BAD_STUB)
            );
            let mut wire = [0xcccc_ccccu32; 38];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            let mut slot = [0xabu8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<usize>();
            for h in [0, source] {
                for flags in [3u32, 2, 0x10_0000] {
                    let borrowed = flags as u16 == 3;
                    let used = if borrowed {
                        12
                    } else if h == 0 {
                        8
                    } else {
                        144
                    };
                    let end = base.add(4 + used);
                    wire.fill(0xcccc_cccc);
                    assert_eq!(HENHMETAFILE_UserSize(&flags, 1, &h), (4 + used) as u32);
                    assert_eq!(HENHMETAFILE_UserMarshal(&flags, p, &h), end);
                    assert_eq!((wire[0], end.read()), (0xcccc_cccc, 0xcc));
                    assert_eq!(
                        wire[1],
                        if borrowed {
                            WDT_INPROC64_CALL
                        } else {
                            WDT_REMOTE_CALL
                        }
                    );
                    if !borrowed && h != 0 {
                        assert_eq!(&wire[2..5], &[h as u32, 128, 128]);
                        assert_eq!(&wire[5..37], &bits);
                    }
                    assert_eq!(HENHMETAFILE_UserUnmarshal(&flags, p, out), end);
                    let handle = out.read_unaligned();
                    assert_eq!(handle == h, borrowed || h == 0);
                    if h != 0 {
                        assert_eq!(enhanced_metafile_bits(handle).unwrap().len(), 128);
                    }
                    HENHMETAFILE_UserFree(&flags, out);
                    assert_eq!((slot[0], slot[9]), (0xab, 0xab));
                    assert_eq!(out.read_unaligned(), handle);
                    assert_eq!(enhanced_metafile_bits(handle).is_some(), borrowed && h != 0);
                    assert!(enhanced_metafile_bits(source).is_some());
                }
            }
            let kind = NdrStorageType::ENH_METAFILE;
            let start = p as usize;
            out.write_unaligned(0x1234);
            for limit in 0..147 {
                assert!(ndr_user_marshal(kind, 2, &2, start, start + limit, out as usize).is_err());
                assert_eq!(out.read_unaligned(), 0x1234);
            }
            for (index, corrupt) in [
                (1, WDT_INPROC64_CALL),
                (4, 127),
                (15, 0),
                (17, 124),
                (32, 1),
            ] {
                let saved = std::mem::replace(&mut wire[index], corrupt);
                assert!(ndr_user_marshal(kind, 2, &2, start, start + 147, out as usize).is_err());
                assert_eq!(out.read_unaligned(), 0x1234);
                wire[index] = saved;
            }
            assert_eq!(DeleteEnhMetaFile(source), 1);
            assert_eq!(
                metafile_size(MetafileKind::Enhanced, 3, source),
                Err(BAD_STUB)
            );
        }
    }

    #[test]
    fn enhanced_stgmedium_owns_remote_copies_and_preserves_inproc_borrows() {
        unsafe {
            let original = SetEnhMetaFileBits(128, empty_emf().as_ptr().cast());
            assert_ne!(original, 0);
            for flags in [2u32, 3] {
                let borrowed = flags == 3;
                let mut source = [0u8; 26];
                let mut target = [0u8; 26];
                let src = medium(&mut source, TYMED_ENHMF, original);
                let dst = medium(&mut target, TYMED_NULL, 0);
                let mut wire = [0xcccc_ccccu32; 40];
                let start = wire.as_mut_ptr().cast::<u8>();
                let n = if borrowed { 24 } else { 156 };
                assert_eq!(STGMEDIUM_UserSize(&flags, 0, src), n as u32);
                assert_eq!(STGMEDIUM_UserMarshal(&flags, start, src), start.add(n));
                assert_eq!(wire[n / 4], 0xcccc_cccc);
                assert_eq!(
                    unmarshal_medium(&flags, start, n - 1, dst),
                    Err(INVALID_BOUND)
                );
                assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                assert_eq!(STGMEDIUM_UserUnmarshal(&flags, start, dst), start.add(n));
                let received = Medium::read(dst).unwrap();
                assert_eq!(received.tymed, TYMED_ENHMF);
                assert_eq!(received.value == original, borrowed);
                assert_eq!(
                    enhanced_metafile_bits(received.value),
                    enhanced_metafile_bits(original)
                );
                STGMEDIUM_UserFree(&flags, dst);
                assert_eq!(enhanced_metafile_bits(received.value).is_some(), borrowed);
                assert!(enhanced_metafile_bits(original).is_some());
            }
            let duplicate = super::super::OleDuplicateData(original as HANDLE, 14, 0) as usize;
            assert_ne!(duplicate, 0);
            assert_ne!(duplicate, original);
            let mut holder = [0u8; 26];
            let m = medium(&mut holder, TYMED_ENHMF, duplicate);
            super::super::ReleaseStgMedium(m.cast());
            assert_eq!(Medium::read(m).unwrap().tymed, TYMED_NULL);
            assert!(enhanced_metafile_bits(duplicate).is_none());
            assert_eq!(DeleteEnhMetaFile(original), 1);
        }
    }

    #[test]
    fn metafile_user_callbacks_preserve_exact_bytes_and_handle_ownership() {
        unsafe {
            let size = bind!(
                HMETAFILE_UserSize,
                unsafe extern "win64" fn(*const u32, u32, *const usize) -> u32
            );
            let marshal = bind!(
                HMETAFILE_UserMarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *const usize) -> *mut u8
            );
            let unmarshal = bind!(
                HMETAFILE_UserUnmarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut usize) -> *mut u8
            );
            let free = bind!(
                HMETAFILE_UserFree,
                unsafe extern "win64" fn(*const u32, *mut usize)
            );
            let src = create_metafile(&WMF).unwrap();
            for value in [0, src] {
                for flags in [0x10_0003u32, 0, 2] {
                    let borrowed = flags as u16 == MSHCTX_INPROC;
                    let len = if borrowed {
                        12
                    } else if value == 0 {
                        8
                    } else {
                        50
                    };
                    let mut data = [0xcccc_ccccu32; 15];
                    let base = data.as_mut_ptr().cast::<u8>();
                    let p = base.add(1);
                    let end = base.add(4 + len);
                    assert_eq!(size(&flags, 1, &value), (4 + len) as u32);
                    assert_eq!(marshal(&flags, p, &value), end);
                    assert_eq!(data[0], 0xcccc_cccc);
                    assert_eq!(end.read(), 0xcc);
                    if borrowed {
                        assert_eq!(data[1], WDT_INPROC64_CALL);
                        assert_eq!(base.add(8).cast::<usize>().read_unaligned(), value);
                    } else {
                        assert_eq!(&data[1..3], &[WDT_REMOTE_CALL, value as u32]);
                        if value != 0 {
                            assert_eq!(&data[3..5], &[34, 34]);
                            assert_eq!(base.add(20).cast::<[u8; 34]>().read_unaligned(), WMF);
                        }
                    }
                    let mut out = [0xabu8; 10];
                    let slot = out.as_mut_ptr().add(1).cast::<usize>();
                    assert_eq!(unmarshal(&flags, p, slot), end);
                    let target = slot.read_unaligned();
                    assert_eq!(target == value, borrowed || value == 0);
                    if value != 0 {
                        assert_eq!(metafile_bits(target).unwrap().as_ref(), WMF);
                    }
                    free(&flags, slot);
                    assert_eq!(slot.read_unaligned(), target);
                    assert_eq!((out[0], out[9]), (0xab, 0xab));
                    assert_eq!(metafile_bits(target).is_some(), borrowed && value != 0);
                    assert!(metafile_bits(src).is_some());
                }
            }
            assert_eq!(DeleteMetaFile(src), 1);
            assert_eq!(metafile_size(MetafileKind::Classic, 3, src), Err(BAD_STUB));
        }
    }

    #[test]
    fn metafile_picture_user_callbacks_preserve_signed_metrics_and_nested_nulls() {
        unsafe {
            let size = bind!(
                HMETAFILEPICT_UserSize,
                unsafe extern "win64" fn(*const u32, u32, *const usize) -> u32
            );
            let marshal = bind!(
                HMETAFILEPICT_UserMarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *const usize) -> *mut u8
            );
            let unmarshal = bind!(
                HMETAFILEPICT_UserUnmarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut usize) -> *mut u8
            );
            let free = bind!(
                HMETAFILEPICT_UserFree,
                unsafe extern "win64" fn(*const u32, *mut usize)
            );
            for bits in [None, Some(&[][..]), Some(&WMF[..])] {
                let src = bits
                    .map(|data| create_metafile_pict(MAP, data).unwrap())
                    .unwrap_or(0);
                let file = if src == 0 {
                    0
                } else {
                    read_metafile_pict(src).unwrap().1
                };
                for flags in [3u32, 2] {
                    let borrowed = flags == 3;
                    let len = if borrowed {
                        12
                    } else if src == 0 {
                        8
                    } else if file == 0 {
                        32
                    } else {
                        74
                    };
                    let mut data = [0xcccc_ccccu32; 21];
                    let base = data.as_mut_ptr().cast::<u8>();
                    let p = base.add(3);
                    let end = base.add(4 + len);
                    assert_eq!(size(&flags, 3, &src), (4 + len) as u32);
                    assert_eq!(marshal(&flags, p, &src), end);
                    assert_eq!((data[0], end.read()), (0xcccc_cccc, 0xcc));
                    if !borrowed && src != 0 {
                        assert_eq!(&data[1..3], &[WDT_REMOTE_CALL, (src as u32).max(1)]);
                        assert_eq!(base.add(12).cast::<[i32; 3]>().read_unaligned(), MAP);
                        assert_eq!(&data[6..9], &[USER_TAG, WDT_REMOTE_CALL, file as u32]);
                        if file != 0 {
                            assert_eq!(&data[9..11], &[34, 34]);
                            assert_eq!(base.add(44).cast::<[u8; 34]>().read_unaligned(), WMF);
                        }
                    }
                    let mut copy = usize::MAX;
                    assert_eq!(unmarshal(&flags, p, &mut copy), end);
                    assert_eq!(copy == src, borrowed || src == 0);
                    let nested = if let Some(expected) = bits {
                        let (metrics, copy_file) = read_metafile_pict(copy).unwrap();
                        assert_eq!(metrics, MAP);
                        assert_eq!(copy_file == file, borrowed || file == 0);
                        if file != 0 {
                            assert_eq!(metafile_bits(copy_file).unwrap().as_ref(), expected);
                        }
                        copy_file
                    } else {
                        0
                    };
                    free(&flags, &mut copy);
                    assert_eq!(is_global_handle(copy as HANDLE), borrowed && src != 0);
                    assert_eq!(metafile_bits(nested).is_some(), borrowed && file != 0);
                }
                free_metafile_pict(src).unwrap();
                assert!(metafile_bits(file).is_none());
            }
        }
    }

    #[test]
    fn metafile_bounds_and_validation_precede_output_or_handle_creation() {
        unsafe {
            let src = create_metafile_pict(MAP, &WMF).unwrap();
            let mut wire = [0xcccc_ccccu32; 20];
            let p = wire.as_mut_ptr().cast::<u8>();
            let start = p as usize;
            let kind = NdrStorageType::METAFILE_PICT;
            let original = &src as *const usize as usize;
            assert_eq!(
                ndr_user_marshal(kind, 0, &2, 1, 77, original),
                Err(INVALID_BOUND)
            );
            assert_eq!(
                ndr_user_marshal(kind, 1, &2, start, start + 73, original),
                Err(INVALID_BOUND)
            );
            assert_eq!(wire, [0xcccc_ccccu32; 20]);
            assert_eq!(
                ndr_user_marshal(kind, 1, &2, start, start + 74, original),
                Ok(start + 74)
            );
            assert_eq!(
                metafile_wire_size(MetafileKind::Picture, 3, p, 74),
                Err(INVALID_TAG)
            );
            let mut target = usize::MAX;
            let out = &mut target as *mut usize as usize;
            for bytes in [0, 7, 8, 19, 23, 31, 32, 39, 40, 73] {
                assert_eq!(
                    ndr_user_marshal(kind, 2, &2, start, start + bytes, out),
                    Err(INVALID_BOUND)
                );
                assert_eq!(target, usize::MAX);
            }
            let snapshot = wire;
            for (word, bad, expected) in [
                (0, 0, INVALID_TAG),
                (5, 0, INVALID_TAG),
                (6, WDT_INPROC64_CALL, INVALID_TAG),
                (9, 36, BAD_STUB),
                (10, 0, BAD_STUB),
                (12, 1, BAD_STUB),
                (17, 0, BAD_STUB),
            ] {
                wire[word] = bad;
                assert_eq!(
                    ndr_user_marshal(kind, 2, &2, start, start + 74, out),
                    Err(expected),
                    "word {word}"
                );
                assert_eq!(target, usize::MAX);
                wire[word] = snapshot[word];
            }
            wire[8..10].copy_from_slice(&[36, 36]);
            assert_eq!(
                metafile_unmarshal(MetafileKind::Picture, 2, p, 76),
                Err(BAD_STUB)
            );
            wire[8..10].copy_from_slice(&[u32::MAX, u32::MAX]);
            assert_eq!(
                metafile_unmarshal(MetafileKind::Picture, 2, p, 76),
                Err(INVALID_BOUND)
            );
            let short = GlobalAlloc(GMEM_MOVEABLE, 23);
            assert!(!short.is_null());
            assert_eq!(read_metafile_pict(short as usize), Err(BAD_STUB));
            assert_eq!(free_metafile_pict(short as usize), Err(BAD_STUB));
            assert!(GlobalFree(short).is_null());
            let wrong = GlobalAlloc(GMEM_MOVEABLE, 24);
            assert!(!wrong.is_null());
            GlobalLock(wrong)
                .cast::<[usize; 3]>()
                .write_unaligned([0, 0, usize::MAX]);
            GlobalUnlock(wrong);
            assert_eq!(
                metafile_size(MetafileKind::Picture, 2, wrong as usize),
                Err(BAD_STUB)
            );
            assert!(GlobalFree(wrong).is_null());
            assert_eq!(create_metafile_pict(MAP, &WMF[..32]), Err(BAD_STUB));
            free_metafile_pict(src).unwrap();
        }
    }

    #[test]
    fn stgmedium_metafile_picture_copies_both_handles_and_borrows_inproc() {
        unsafe {
            for flags in [3u32, 2] {
                let original = create_metafile_pict(MAP, &WMF).unwrap();
                let file = read_metafile_pict(original).unwrap().1;
                let mut source = [0; 26];
                let mut target = [0; 26];
                let src = medium(&mut source, TYMED_MFPICT, original);
                let dst = medium(&mut target, TYMED_NULL, 0);
                let borrowed = flags == 3;
                let len = if borrowed { 24 } else { 86 };
                let mut wire = [0xcccc_ccccu32; 22];
                let p = wire.as_mut_ptr().cast::<u8>();
                assert_eq!(STGMEDIUM_UserSize(&flags, 0, src), len as u32);
                assert_eq!(STGMEDIUM_UserMarshal(&flags, p, src), p.add(len));
                assert_eq!((wire[0], wire[2]), (TYMED_MFPICT, 0));
                assert_eq!(
                    unmarshal_medium(&flags, p, len - 1, dst),
                    Err(INVALID_BOUND)
                );
                assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                if !borrowed {
                    p.add(8).cast::<u32>().write_unaligned(1);
                    assert_eq!(unmarshal_medium(&flags, p, len, dst), Err(CANNOT_SUPPORT));
                    p.add(8).cast::<u32>().write_unaligned(0);
                    free_metafile_pict(original).unwrap();
                    assert!(metafile_bits(file).is_none());
                }
                assert_eq!(STGMEDIUM_UserUnmarshal(&flags, p, dst), p.add(len));
                let result = Medium::read(dst).unwrap();
                assert_eq!(result.tymed, TYMED_MFPICT);
                let (metrics, nested) = read_metafile_pict(result.value).unwrap();
                assert_eq!(metrics, MAP);
                assert_eq!(metafile_bits(nested).unwrap().as_ref(), WMF);
                assert_eq!(nested == file, borrowed);
                STGMEDIUM_UserFree(&flags, dst);
                assert_eq!(metafile_bits(nested).is_some(), borrowed);
                assert_eq!(is_global_handle(result.value as HANDLE), borrowed);
                if borrowed {
                    free_metafile_pict(original).unwrap();
                }
                assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
            }
        }
    }

    #[test]
    fn stgmedium_global_distinguishes_remote_copy_and_inproc_borrow() {
        unsafe {
            let size = bind!(
                STGMEDIUM_UserSize,
                unsafe extern "win64" fn(*const u32, u32, *const u8) -> u32
            );
            let marshal = bind!(
                STGMEDIUM_UserMarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *const u8) -> *mut u8
            );
            let unmarshal = bind!(
                STGMEDIUM_UserUnmarshal,
                unsafe extern "win64" fn(*const u32, *mut u8, *mut u8) -> *mut u8
            );
            let free = bind!(
                STGMEDIUM_UserFree,
                unsafe extern "win64" fn(*const u32, *mut u8)
            );
            for flags in [0u32, 2, 3] {
                for len in [0, 5] {
                    let handle = GlobalAlloc(GMEM_MOVEABLE, len);
                    assert!(!handle.is_null());
                    let expected = [9, 0, 3, 0, 4u8];
                    if len > 0 {
                        GlobalLock(handle)
                            .cast::<[u8; 5]>()
                            .write_unaligned(expected);
                        GlobalUnlock(handle);
                    }
                    let mut source = [0x7f; 26];
                    let mut target = [0x6a; 26];
                    let src = medium(&mut source, TYMED_HGLOBAL, handle as usize);
                    let dst = medium(&mut target, TYMED_NULL, 0);
                    let mut wire = [0xcccc_ccccu32; 14];
                    let base = wire.as_mut_ptr().cast::<u8>();
                    let p = base.add(3);
                    let inproc = flags == 3;
                    let bytes = if inproc { 28 } else { 36 + len };
                    assert_eq!(size(&flags, 3, src), bytes as u32);
                    assert_eq!(marshal(&flags, p, src), base.add(bytes));
                    assert_eq!(wire[0], 0xcccc_cccc);
                    assert_eq!(wire[1], TYMED_HGLOBAL);
                    assert_ne!(wire[2], 0);
                    assert_eq!(wire[3], 0);
                    if inproc {
                        assert_eq!(wire[4], WDT_INPROC64_CALL);
                        assert_eq!(base.add(20).cast::<HANDLE>().read_unaligned(), handle);
                    } else {
                        assert_eq!(wire[4], WDT_REMOTE_CALL);
                        assert_eq!(wire[5], wire[7]);
                        assert_eq!((wire[6], wire[8]), (len as u32, len as u32));
                    }
                    let wrong = if inproc { 2 } else { 3 };
                    assert_eq!(unmarshal(&wrong, p, dst), p);
                    assert_eq!(dst.cast::<u32>().read_unaligned(), TYMED_NULL);
                    assert_eq!(unmarshal(&flags, p, dst), base.add(bytes));
                    let result = Medium::read(dst).unwrap();
                    assert_eq!(result.tymed, TYMED_HGLOBAL);
                    let copy = result.value as HANDLE;
                    assert_eq!(copy == handle, inproc);
                    assert_eq!(GlobalSize(copy), len);
                    if len > 0 {
                        let data = GlobalLock(copy);
                        assert_eq!(data.cast::<[u8; 5]>().read_unaligned(), expected);
                        GlobalUnlock(copy);
                    }
                    free(&flags, dst);
                    assert_eq!(is_global_handle(copy), inproc);
                    assert!(is_global_handle(handle));
                    assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                    assert_eq!((target[0], target[5], target[25]), (0x6a, 0x6a, 0x6a));
                    assert!(GlobalFree(handle).is_null());
                }
            }
        }
    }

    #[test]
    fn stgmedium_bitmap_validates_nested_size_and_handle_ownership() {
        use crate::misc::gdi32::{CreateBitmap, DeleteObject, GetBitmapBits, GetObjectType};

        unsafe {
            let pixels = [0x0011_2233, 0x4455_6677, 0x8899_aabb, 0xccdd_eeffu32];
            let original = CreateBitmap(2, 2, 1, 32, pixels.as_ptr().cast());
            assert_ne!(original, 0);
            let mut source = [0; 26];
            let mut target = [0; 26];
            let src = medium(&mut source, TYMED_GDI, original);
            let dst = medium(&mut target, TYMED_NULL, 0);
            for flags in [2u32, 3] {
                let mut wire = [0xcccc_ccccu32; 17];
                let base = wire.as_mut_ptr().cast::<u8>();
                let p = base.add(1);
                let inproc = flags == 3;
                let size = if inproc { 24 } else { 64 };
                let end = base.add(size);
                assert_eq!(STGMEDIUM_UserSize(&flags, 1, src), size as u32);
                assert_eq!(STGMEDIUM_UserMarshal(&flags, p, src), end);
                assert_eq!(wire[0], 0xcccc_cccc);
                assert_eq!(wire[1..4], [TYMED_GDI, original as u32, 0]);
                assert_eq!(wire[size / 4], 0xcccc_cccc);
                if !inproc {
                    assert_eq!(wire[4..7], [WDT_REMOTE_CALL, original as u32, 16]);
                    assert_eq!(wire[12..16], pixels);
                    let count = base.add(24).cast::<u32>();
                    count.write_unaligned(15);
                    assert_eq!(unmarshal_medium(&flags, p, usize::MAX, dst), Err(BAD_STUB));
                    assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                    count.write_unaligned(16);
                }
                assert_eq!(STGMEDIUM_UserUnmarshal(&flags, p, dst), end);
                let copy = Medium::read(dst).unwrap();
                assert_eq!(copy.tymed, TYMED_GDI);
                assert_eq!(copy.value == original, inproc);
                let mut actual = [0u32; 4];
                assert_eq!(
                    GetBitmapBits(copy.value, 16, actual.as_mut_ptr().cast()),
                    16
                );
                assert_eq!(actual, pixels);
                assert_eq!(
                    unmarshal_medium(&flags, p, usize::MAX, dst),
                    Err(CANNOT_SUPPORT)
                );
                STGMEDIUM_UserFree(&flags, dst);
                assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                assert_eq!(GetObjectType(copy.value), if inproc { 7 } else { 0 });
                assert_eq!(GetObjectType(original), 7);
            }
            assert_eq!(DeleteObject(original), 1);
        }
    }

    #[test]
    fn stgmedium_null_ids_bad_counts_and_unsupported_payloads() {
        unsafe {
            let mut source = [0; 26];
            let mut target = [0; 26];
            let mut wire = [0xcccc_ccccu32; 12];
            let p = wire.as_mut_ptr().cast::<u8>();
            let dst = medium(&mut target, TYMED_NULL, 0);
            for kind in [
                TYMED_NULL,
                TYMED_HGLOBAL,
                TYMED_ISTREAM,
                TYMED_ISTORAGE,
                TYMED_MFPICT,
                TYMED_ENHMF,
                TYMED_GDI,
            ] {
                let src = medium(&mut source, kind, 0);
                let bytes = if kind == TYMED_NULL { 8 } else { 12 };
                assert_eq!(STGMEDIUM_UserSize(&2, 0, src), bytes as u32);
                assert_eq!(STGMEDIUM_UserMarshal(&2, p, src), p.add(bytes));
                assert_eq!(STGMEDIUM_UserUnmarshal(&2, p, dst), p.add(bytes));
                assert_eq!(Medium::read(dst).unwrap().tymed, kind);
                assert_eq!(Medium::read(dst).unwrap().value, 0);
                STGMEDIUM_UserFree(&2, dst);
            }
            let invalid = medium(&mut source, TYMED_ENHMF, 1);
            assert_eq!(size_medium(&2, 0, invalid), Err(BAD_STUB));
            wire[..5].copy_from_slice(&[TYMED_ENHMF, 1, 0, WDT_REMOTE_CALL, 0]);
            assert_eq!(unmarshal_medium(&2, p, usize::MAX, dst), Err(BAD_STUB));
            assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
            wire[..3].copy_from_slice(&[TYMED_FILE, 0, 0]);
            assert_eq!(
                unmarshal_medium(&2, p, usize::MAX, dst),
                Err(CANNOT_SUPPORT)
            );
            assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
            let src = medium(&mut source, TYMED_FILE, 1);
            let before = wire;
            assert_eq!(size_medium(&2, 0, src), Err(CANNOT_SUPPORT));
            assert_eq!(STGMEDIUM_UserMarshal(&2, p, src), p);
            assert_eq!(wire, before);
            wire[..8].copy_from_slice(&[TYMED_HGLOBAL, 1, 0, WDT_REMOTE_CALL, 11, 4, 11, 4]);
            for (i, bad) in [
                (0, 99),
                (0, TYMED_ISTREAM),
                (0, TYMED_FILE),
                (2, 1),
                (3, 0),
                (4, 0),
                (6, 9),
                (7, 2),
            ] {
                let before = wire[i];
                wire[i] = bad;
                assert_eq!(STGMEDIUM_UserUnmarshal(&2, p, dst), p);
                assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
                wire[i] = before;
            }
            wire[5] = u32::MAX;
            wire[7] = u32::MAX;
            assert_eq!(unmarshal_medium(&2, p, usize::MAX, dst), Err(INVALID_BOUND));
            assert_eq!((wire[5], wire[7]), (u32::MAX, u32::MAX));
            assert_eq!(STGMEDIUM_UserSize(&2, u32::MAX - 1, dst), u32::MAX - 1);
        }
    }

    #[test]
    fn stgmedium_stream_replaces_only_after_validating_the_local_record() {
        use crate::misc::ole32::{
            memory_stream, CoInitializeEx, CoUninitialize, GetHGlobalFromStream,
        };
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let stream = memory_stream(&[7, 8]);
            let old = memory_stream(&[6, 5]);
            let mut source = [0; 26];
            let mut target = [0; 26];
            let src = medium(&mut source, TYMED_ISTREAM, stream as usize);
            let dst = medium(&mut target, TYMED_ISTREAM, old as usize);
            let mut wire = [0xcccc_ccccu32; 24];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            assert_eq!(STGMEDIUM_UserSize(flags, 1, src), 92);
            assert_eq!(STGMEDIUM_UserMarshal(flags, p, src), base.add(92));
            assert_eq!(
                wire[..7],
                [0xcccc_cccc, TYMED_ISTREAM, 1, 0, 68, 68, 0x574f_454d]
            );
            base.add(4).cast::<u32>().write_unaligned(TYMED_ISTORAGE);
            assert_eq!(
                unmarshal_medium(flags, p, usize::MAX, dst),
                Err(CANNOT_SUPPORT)
            );
            assert_eq!(Medium::read(dst).unwrap().value, old as usize);
            base.add(4).cast::<u32>().write_unaligned(TYMED_ISTREAM);
            assert_eq!(STGMEDIUM_UserUnmarshal(flags, p, dst), base.add(92));
            let mut hglobal = null_mut();
            assert_eq!(
                GetHGlobalFromStream(old, &mut hglobal),
                crate::types::E_INVALIDARG
            );
            assert_eq!(Medium::read(dst).unwrap().value, stream as usize);
            STGMEDIUM_UserFree(flags, dst);
            assert_eq!(Medium::read(dst).unwrap().tymed, TYMED_NULL);
            assert_eq!(com_call_release(stream), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn storage_and_release_owner_are_independent_and_rollback_together() {
        use crate::misc::ole32::{
            memory_stream, CoInitializeEx, CoUninitialize, GetHGlobalFromStream,
        };
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let stream = memory_stream(&[7, 8]);
            let owner = memory_stream(&[1, 2]);
            let previous = memory_stream(&[6]);
            let previous_owner = memory_stream(&[5]);
            let mut source = [0; 26];
            let mut target = [0; 26];
            let src = medium(&mut source, TYMED_ISTREAM, stream as usize);
            let dst = medium(&mut target, TYMED_ISTREAM, previous as usize);
            src.add(16).cast::<usize>().write_unaligned(owner as usize);
            dst.add(16)
                .cast::<usize>()
                .write_unaligned(previous_owner as usize);
            let mut wire = [0xcccc_ccccu32; 44];
            let base = wire.as_mut_ptr().cast::<u8>();
            let p = base.add(1);
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            assert_eq!(STGMEDIUM_UserSize(flags, 1, src), 168);
            assert_eq!(STGMEDIUM_UserMarshal(flags, p, src), base.add(168));
            assert_eq!(
                wire[..7],
                [0xcccc_cccc, TYMED_ISTREAM, 1, 1, 68, 68, 0x574f_454d]
            );
            assert_eq!(wire[23..26], [68, 68, 0x574f_454d]);
            assert_eq!(wire[42], 0xcccc_cccc);
            STGMEDIUM_UserFree(flags, src);
            assert_eq!(Medium::read(src).unwrap().release, 0);
            let mut global = null_mut();
            assert_eq!(GetHGlobalFromStream(stream, &mut global), 0);
            assert_eq!(GetHGlobalFromStream(owner, &mut global), 0);
            assert_eq!(unmarshal_medium(flags, p, 166, dst), Err(INVALID_BOUND));
            wire[24] ^= 1;
            assert_eq!(unmarshal_medium(flags, p, 167, dst), Err(BAD_STUB));
            assert_eq!(Medium::read(dst).unwrap().value, previous as usize);
            assert_eq!(Medium::read(dst).unwrap().release, previous_owner as usize);
            assert_eq!(GetHGlobalFromStream(previous, &mut global), 0);
            assert_eq!(GetHGlobalFromStream(previous_owner, &mut global), 0);
            wire[24] ^= 1;
            assert_eq!(STGMEDIUM_UserUnmarshal(flags, p, dst), base.add(168));
            assert_eq!(Medium::read(dst).unwrap().value, stream as usize);
            assert_eq!(Medium::read(dst).unwrap().release, owner as usize);
            assert_eq!(
                GetHGlobalFromStream(previous, &mut global),
                crate::types::E_INVALIDARG
            );
            assert_eq!(
                GetHGlobalFromStream(previous_owner, &mut global),
                crate::types::E_INVALIDARG
            );
            // Null content releases the stream. A null owner ID leaves
            // pUnkForRelease installed until UserFree.
            wire[1..4].copy_from_slice(&[TYMED_ISTREAM, 0, 0]);
            assert_eq!(STGMEDIUM_UserUnmarshal(flags, p, dst), base.add(16));
            assert_eq!(Medium::read(dst).unwrap().value, 0);
            assert_eq!(Medium::read(dst).unwrap().release, owner as usize);
            assert_eq!(
                GetHGlobalFromStream(stream, &mut global),
                crate::types::E_INVALIDARG
            );
            assert_eq!(GetHGlobalFromStream(owner, &mut global), 0);
            STGMEDIUM_UserFree(flags, dst);
            assert_eq!(Medium::read(dst).unwrap().release, 0);
            assert_eq!(
                GetHGlobalFromStream(owner, &mut global),
                crate::types::E_INVALIDARG
            );
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn release_owner_transfers_with_null_or_borrowed_handles_only() {
        use crate::misc::ole32::{memory_stream, CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let global = GlobalAlloc(GMEM_MOVEABLE, 8);
            let owner = memory_stream(&[1, 2, 3]);
            let mut source = [0; 26];
            let mut target = [0; 26];
            let mut wire = [0xcccc_ccccu32; 32];
            let p = wire.as_mut_ptr().cast::<u8>();
            for (kind, value, bytes) in [(TYMED_NULL, 0, 84), (TYMED_HGLOBAL, global as usize, 100)]
            {
                let src = medium(&mut source, kind, value);
                let dst = medium(&mut target, TYMED_NULL, 0);
                src.add(16).cast::<usize>().write_unaligned(owner as usize);
                let cb = [3u32; 8];
                let flags = cb.as_ptr();
                assert_eq!(size_medium(&2, 0, src), Err(CANNOT_SUPPORT));
                if value != 0 {
                    assert_eq!(size_medium(&4, 0, src), Err(CANNOT_SUPPORT));
                }
                assert_eq!(STGMEDIUM_UserSize(flags, 0, src), bytes as u32);
                assert_eq!(STGMEDIUM_UserMarshal(flags, p, src), p.add(bytes));
                assert_eq!(wire[if value != 0 { 2 } else { 1 }], 1);
                assert_eq!(STGMEDIUM_UserUnmarshal(flags, p, dst), p.add(bytes));
                assert_eq!(Medium::read(dst).unwrap().value, value);
                assert_eq!(Medium::read(dst).unwrap().release, owner as usize);
                STGMEDIUM_UserFree(flags, dst);
                assert_eq!(Medium::read(dst).unwrap().release, 0);
                assert!(is_global_handle(global));
            }
            assert!(GlobalFree(global).is_null());
            assert_eq!(com_call_release(owner), 0);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn ndr_storage_limit_applies_before_reads_and_writes() {
        use NdrStorageType::{Snb, StgMedium};
        unsafe {
            let mut wire = [0xcccc_ccccu32; 8];
            let base = wire.as_mut_ptr().cast::<u8>() as usize;
            let mut empty = null_mut::<*mut u16>();
            let mut target = [0; 26];
            let medium = medium(&mut target, TYMED_NULL, 0);
            for (kind, value, size) in [
                (Snb, ptr::addr_of_mut!(empty) as usize, 16usize),
                (StgMedium, medium as usize, 12),
            ] {
                let before = wire;
                assert_eq!(
                    ndr_user_marshal(kind, 0, &2, 1, size - 1, value),
                    Err(INVALID_BOUND)
                );
                assert_eq!(ndr_user_marshal(kind, 0, &2, 1, size, value), Ok(size));
                assert_eq!(
                    ndr_user_marshal(kind, 1, &2, base + 1, base + size - 1, value),
                    Err(INVALID_BOUND)
                );
                assert_eq!(wire, before);
                assert_eq!(
                    ndr_user_marshal(kind, 1, &2, base + 1, base + size, value),
                    Ok(base + size)
                );
                assert_eq!(
                    ndr_user_marshal(kind, 2, &2, base + 1, base + size - 1, value),
                    Err(INVALID_BOUND)
                );
                assert_eq!(
                    ndr_user_marshal(kind, 2, &2, base + 1, base + size, value),
                    Ok(base + size)
                );
                assert_eq!(ndr_user_marshal(kind, 3, &2, 0, 0, value), Ok(0));
            }
        }
    }

    #[test]
    fn local_storage_survives_the_senders_release() {
        use crate::misc::coml2::{
            CreateILockBytesOnHGlobal, ReadClassStg, StgCreateDocfileOnILockBytes, WriteClassStg,
        };
        use crate::misc::ole32::{CoInitializeEx, CoUninitialize};
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), 2), 0);
            let mut backing = null_mut();
            let mut storage = null_mut();
            assert_eq!(CreateILockBytesOnHGlobal(null_mut(), 1, &mut backing), 0);
            // STGM_CREATE | STGM_SHARE_EXCLUSIVE | STGM_READWRITE.
            assert_eq!(
                StgCreateDocfileOnILockBytes(backing, 0x1012, 0, &mut storage),
                0
            );
            com_call_release(backing);
            let class = Guid::from_bytes(crate::misc::new_guid());
            assert_eq!(WriteClassStg(storage, &class), 0);
            let mut source = [0; 26];
            let mut target = [0; 26];
            let src = medium(&mut source, TYMED_ISTORAGE, storage as usize);
            let dst = medium(&mut target, TYMED_NULL, 0);
            let mut wire = [0u32; 22];
            let p = wire.as_mut_ptr().cast::<u8>();
            let cb = [3u32; 8];
            let flags = cb.as_ptr();
            assert_eq!(STGMEDIUM_UserSize(flags, 0, src), 88);
            assert_eq!(STGMEDIUM_UserMarshal(flags, p, src), p.add(88));
            STGMEDIUM_UserFree(flags, src);
            assert_eq!(STGMEDIUM_UserUnmarshal(flags, p, dst), p.add(88));
            let result = Medium::read(dst).unwrap();
            assert_eq!(result.tymed, TYMED_ISTORAGE);
            let mut returned = Guid::ZERO;
            assert_eq!(ReadClassStg(result.value as *mut _, &mut returned), 0);
            assert_eq!(returned, class);
            STGMEDIUM_UserFree(flags, dst);
            CoUninitialize();
        })
        .join()
        .unwrap();
    }
}
