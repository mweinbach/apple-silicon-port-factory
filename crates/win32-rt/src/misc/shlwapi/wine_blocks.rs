//! SHLWAPI compact data block lists, adapted from Wine 12.0-rc2
//! dlls/shlwapi/clist.c, Copyright 2002 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{valid_buffer, valid_table};
use crate::com::com_call_slot;
use crate::kernel32::memory::{inaccessible, LocalAlloc, LocalFree, LocalReAlloc};
use crate::types::{
    BOOL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, LPCVOID, LPVOID, TRUE,
};
use std::ptr::{self, null_mut};

const LMEM_ZEROINIT: u32 = 0x40;
const LMEM_MOVEABLE: u32 = 0x02;
const STG_E_MEDIUMFULL: HRESULT = 0x80030070_u32 as _;
const CONTAINER: u32 = u32::MAX;
const TERMINATOR: usize = size_of::<u32>();

#[repr(C)]
struct Header {
    size: u32,
    signature: u32,
}
const HEADER: usize = size_of::<Header>();

// In memory a non-DWORD-sized item has two headers. The outer one
// describes the entire padded allocation. Only the inner one and its
// original payload are serialized. A final zero DWORD has no signature.
struct Item {
    offset: usize,
    span: usize,
    data: *mut u8,
    header: Header,
}

impl Item {
    fn matches(&self, signature: u32) -> bool {
        self.header.signature == signature
            || (signature == CONTAINER && self.span != self.header.size as usize)
    }
}

struct List {
    base: *mut u8,
    offset: usize,
    capacity: usize,
    raw: bool,
}

impl List {
    // Read-only operations also accept packed lists supplied directly by
    // the caller. Mutations require a resizable local heap allocation.
    unsafe fn new(base: LPVOID, mutable: bool) -> Option<Self> {
        if base.is_null() {
            return None;
        }
        let extent = if mutable {
            Some(crate::heap::size_in(crate::heap::process_heap(), 0, base)?)
        } else {
            crate::heap::size(base)
        };
        if let Some(len) = extent {
            inaccessible(base as usize, len, mutable)
                .is_none()
                .then_some(())?;
        }
        Some(Self {
            base: base.cast(),
            offset: 0,
            capacity: extent.unwrap_or(u32::MAX as usize),
            raw: extent.is_none(),
        })
    }

    // Reallocating or freeing a list invalidates any pointer into it.
    // Even an unaligned output slot straddling the block must be rejected.
    fn overlaps(&self, addr: usize, size: usize) -> bool {
        let base = self.base as usize;
        addr < base.saturating_add(self.capacity) && base < addr.saturating_add(size)
    }

    fn fits(&self, count: usize) -> bool {
        count <= self.capacity - self.offset
            && (!self.raw
                || inaccessible(self.base.wrapping_add(self.offset) as usize, count, false)
                    .is_none())
    }

    unsafe fn next(&mut self) -> Result<Option<Item>, HRESULT> {
        if !self.fits(TERMINATOR) {
            return Err(E_INVALIDARG);
        }
        let offset = self.offset;
        let outer = self.base.wrapping_add(offset);
        let span = outer.cast::<u32>().read_unaligned() as usize;
        if span == 0 {
            return Ok(None);
        }
        if span < HEADER || !self.fits(span) {
            return Err(E_INVALIDARG);
        }
        let mut data = outer;
        let mut header = outer.cast::<Header>().read_unaligned();
        if header.signature == CONTAINER {
            if span < HEADER * 2 {
                return Err(E_INVALIDARG);
            }
            data = outer.wrapping_add(HEADER);
            header = data.cast::<Header>().read_unaligned();
            if !(HEADER..=span - HEADER).contains(&(header.size as usize)) {
                return Err(E_INVALIDARG);
            }
        }
        self.offset += span;
        Ok(Some(Item {
            offset,
            span,
            data,
            header,
        }))
    }
}

unsafe fn valid_slot(slot: *mut LPVOID) -> bool {
    valid_buffer(slot, size_of::<LPVOID>(), true)
}

pub(super) unsafe extern "win64" fn SHAddDataBlock(slot: *mut LPVOID, item: LPCVOID) -> BOOL {
    if !valid_slot(slot) || item.is_null() || inaccessible(item as usize, HEADER, false).is_some() {
        return FALSE;
    }
    let extent = crate::heap::size(item.cast_mut());
    if extent.is_some_and(|len| len < HEADER) {
        return FALSE;
    }
    let header = item.cast::<Header>().read_unaligned();
    let size = header.size as usize;
    if size < HEADER
        || extent.is_some_and(|len| len < size)
        || header.signature == CONTAINER
        || inaccessible(item as usize, size, false).is_some()
    {
        return FALSE;
    }
    let span = if size & 3 == 0 {
        size
    } else {
        ((size + 3) & !3) + HEADER
    };
    let old = slot.read_unaligned();
    let mut used = 0;
    let mut alias = None;
    if !old.is_null() {
        let Some(mut list) = List::new(old, true) else {
            return FALSE;
        };
        loop {
            match list.next() {
                Ok(None) => break,
                Ok(Some(_)) => (),
                Err(_) => return FALSE,
            }
        }
        used = list.offset;
        // A caller can append a second copy of a previous find result.
        // Rebase it after LocalReAlloc, which can move the original block.
        if list.overlaps(item as usize, size) {
            let Some(offset) = (item as usize).checked_sub(old as usize) else {
                return FALSE;
            };
            if offset + size > used {
                return FALSE;
            }
            alias = Some(offset);
        }
        if list.overlaps(slot as usize, size_of::<LPVOID>()) {
            return FALSE;
        }
    }
    let Some(total) = used
        .checked_add(span + TERMINATOR)
        .filter(|&len| len <= u32::MAX as usize)
    else {
        return FALSE;
    };
    let base = if old.is_null() {
        LocalAlloc(LMEM_ZEROINIT, total)
    } else {
        LocalReAlloc(old, total, LMEM_MOVEABLE | LMEM_ZEROINIT)
    };
    if base.is_null() {
        return FALSE;
    }
    let source = match alias {
        Some(offset) => base.cast::<u8>().add(offset).cast_const(),
        None => item.cast::<u8>(),
    };
    let start = base.cast::<u8>().add(used);
    let mut data = start;
    if span != size {
        start.cast::<Header>().write_unaligned(Header {
            size: span as u32,
            signature: CONTAINER,
        });
        data = start.add(HEADER);
        data.add(size).write_bytes(0, span - HEADER - size);
    }
    ptr::copy(source, data, size);
    start.add(span).cast::<u32>().write_unaligned(0);
    slot.write_unaligned(base);
    TRUE
}

pub(super) unsafe extern "win64" fn SHFindDataBlock(base: LPVOID, signature: u32) -> LPVOID {
    let Some(mut list) = List::new(base, false) else {
        return null_mut();
    };
    while let Ok(Some(item)) = list.next() {
        if item.matches(signature) {
            return if signature == CONTAINER {
                list.base.wrapping_add(item.offset).cast()
            } else {
                item.data.cast()
            };
        }
    }
    null_mut()
}

pub(super) unsafe extern "win64" fn SHRemoveDataBlock(slot: *mut LPVOID, signature: u32) -> BOOL {
    if !valid_slot(slot) {
        return FALSE;
    }
    let base = slot.read_unaligned();
    let Some(mut list) = List::new(base, true) else {
        return FALSE;
    };
    if list.overlaps(slot as usize, size_of::<LPVOID>()) {
        return FALSE;
    }
    let mut found = None;
    loop {
        match list.next() {
            Ok(None) => break,
            Ok(Some(item)) if found.is_none() && item.matches(signature) => found = Some(item),
            Ok(Some(_)) => (),
            Err(_) => return FALSE,
        }
    }
    let Some(item) = found else { return FALSE };
    if list.offset == item.span {
        if !LocalFree(base).is_null() {
            return FALSE;
        }
        slot.write_unaligned(null_mut());
    } else {
        let next = item.offset + item.span;
        let end = list.offset + TERMINATOR;
        ptr::copy(list.base.add(next), list.base.add(item.offset), end - next);
        // If shrinking fails, the original, already compacted list remains valid.
        let smaller = LocalReAlloc(base, end - item.span, LMEM_MOVEABLE | LMEM_ZEROINIT);
        if !smaller.is_null() {
            slot.write_unaligned(smaller);
        }
    }
    TRUE
}

pub(super) unsafe extern "win64" fn SHFreeDataBlockList(base: LPVOID) {
    if !base.is_null() {
        LocalFree(base);
    }
}

pub(super) unsafe extern "win64" fn SHWriteDataBlockList(stream: LPVOID, base: LPVOID) -> HRESULT {
    if !valid_table(stream, 4) {
        return E_POINTER;
    }
    // A stream may make a nested guest call and release the source list.
    // Take a snapshot while retaining the one-Write-per-record contract.
    let mut bytes = Vec::<u8>::new();
    let mut sizes = Vec::new();
    if !base.is_null() {
        let Some(mut list) = List::new(base, false) else {
            return E_INVALIDARG;
        };
        loop {
            let item = match list.next() {
                Ok(None) => break,
                Ok(Some(item)) => item,
                Err(hr) => return hr,
            };
            let len = item.header.size as usize;
            if bytes.try_reserve(len).is_err() || sizes.try_reserve(1).is_err() {
                return E_OUTOFMEMORY;
            }
            bytes.extend_from_slice(std::slice::from_raw_parts(item.data, len));
            sizes.push(item.header.size);
        }
    }
    let mut offset = 0;
    let mut written = 0u32;
    for size in sizes {
        written = 0;
        let hr = com_call_slot(
            stream,
            4,
            bytes.as_ptr().add(offset) as u64,
            size as u64,
            &mut written as *mut _ as u64,
        );
        if hr < 0 {
            return hr;
        }
        if written != size {
            return STG_E_MEDIUMFULL;
        }
        offset += size as usize;
    }
    let zero = 0u32;
    com_call_slot(
        stream,
        4,
        &zero as *const _ as u64,
        TERMINATOR as u64,
        &mut written as *mut _ as u64,
    )
}

pub(super) unsafe extern "win64" fn SHReadDataBlockList(
    stream: LPVOID,
    slot: *mut LPVOID,
) -> HRESULT {
    if stream.is_null() || !valid_slot(slot) {
        return E_POINTER;
    }
    let old = slot.read_unaligned();
    if !old.is_null() {
        let Some(list) = List::new(old, true) else {
            return E_INVALIDARG;
        };
        if list.overlaps(slot as usize, size_of::<LPVOID>())
            || list.overlaps(stream as usize, size_of::<LPVOID>())
        {
            return E_INVALIDARG;
        }
    }
    if !valid_table(stream, 3) {
        return E_POINTER;
    }
    if !old.is_null() {
        if !LocalFree(old).is_null() {
            return E_INVALIDARG;
        }
        slot.write_unaligned(null_mut());
    }
    let mut buffer = Vec::<u8>::new();
    loop {
        let mut size = 0u32;
        let mut read = 0u32;
        let hr = com_call_slot(
            stream,
            3,
            &mut size as *mut _ as u64,
            TERMINATOR as u64,
            &mut read as *mut _ as u64,
        );
        if hr < 0 || read as usize != TERMINATOR || size == 0 {
            return hr;
        }
        if size > u16::MAX as u32 {
            // The next object belongs to the caller. Leave its size on
            // the stream when seeking is supported.
            let mut pos = 0u64;
            if valid_table(stream, 5)
                && com_call_slot(stream, 5, 0, 1, &mut pos as *mut _ as u64) >= 0
            {
                com_call_slot(stream, 5, pos.wrapping_sub(TERMINATOR as u64), 0, 0);
            }
            return hr;
        }
        let len = size as usize;
        if len < HEADER {
            continue;
        }
        buffer.clear();
        if buffer.try_reserve(len).is_err() {
            return E_OUTOFMEMORY;
        }
        buffer.resize(len, 0);
        buffer[..TERMINATOR].copy_from_slice(&size.to_le_bytes());
        read = 0;
        let hr = com_call_slot(
            stream,
            3,
            buffer.as_mut_ptr().add(TERMINATOR) as u64,
            (len - TERMINATOR) as u64,
            &mut read as *mut _ as u64,
        );
        if hr < 0 || read as usize != len - TERMINATOR {
            return hr;
        }
        if buffer.as_ptr().cast::<Header>().read_unaligned().signature != CONTAINER
            && SHAddDataBlock(slot, buffer.as_ptr().cast()) == FALSE
        {
            return E_OUTOFMEMORY;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable};
    use crate::misc::{shcore, shlwapi::SHCreateStreamWrapper};
    use crate::types::{E_FAIL, S_OK};

    const ALIGNED: [u8; 12] = [12, 0, 0, 0, 21, 0, 0, 0, 1, 2, 3, 4];
    const ODD: [u8; 9] = [9, 0, 0, 0, 24, 0, 0, 0, 99];

    #[test]
    fn ordinal_only_data_block_functions_have_typed_addresses() {
        let write: unsafe extern "win64" fn(LPVOID, LPVOID) -> HRESULT = SHWriteDataBlockList;
        let read: unsafe extern "win64" fn(LPVOID, *mut LPVOID) -> HRESULT = SHReadDataBlockList;
        let free: unsafe extern "win64" fn(LPVOID) = SHFreeDataBlockList;
        let add: unsafe extern "win64" fn(*mut LPVOID, LPCVOID) -> BOOL = SHAddDataBlock;
        let remove: unsafe extern "win64" fn(*mut LPVOID, u32) -> BOOL = SHRemoveDataBlock;
        let find: unsafe extern "win64" fn(LPVOID, u32) -> LPVOID = SHFindDataBlock;
        for (ordinal, name, address) in [
            (17, "SHWriteDataBlockList", write as *const ()),
            (18, "SHReadDataBlockList", read as *const ()),
            (19, "SHFreeDataBlockList", free as *const ()),
            (20, "SHAddDataBlock", add as *const ()),
            (21, "SHRemoveDataBlock", remove as *const ()),
            (22, "SHFindDataBlock", find as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ordinal), Some(address));
            assert_eq!(crate::lookup("shlwapi.dll", name), None);
        }
    }

    #[test]
    fn append_wrap_find_duplicate_and_remove_at_unaligned_addresses() {
        unsafe {
            let mut output = [0xa5u8; 10];
            let slot = output.as_mut_ptr().add(1).cast::<LPVOID>();
            slot.write_unaligned(null_mut());
            let mut raw = [0u8; 10];
            raw[1..].copy_from_slice(&ODD);
            assert_eq!(SHAddDataBlock(slot, raw.as_ptr().add(1).cast()), TRUE);
            assert_eq!(SHAddDataBlock(slot, ALIGNED.as_ptr().cast()), TRUE);
            let base = slot.read_unaligned();
            assert_eq!(crate::kernel32::memory::LocalSize(base), 36);
            assert_eq!(base.cast::<u32>().read_unaligned(), 20);
            assert_eq!(SHFindDataBlock(base, CONTAINER), base);
            let inner = SHFindDataBlock(base, 24);
            assert_eq!(inner, base.cast::<u8>().add(8).cast());
            assert_eq!(inner.cast::<[u8; 9]>().read_unaligned(), ODD);
            assert_eq!(
                base.cast::<u8>().add(17).cast::<[u8; 3]>().read_unaligned(),
                [0; 3]
            );
            assert_eq!(SHFindDataBlock(base, 21), base.cast::<u8>().add(20).cast());
            assert_eq!(SHAddDataBlock(slot, inner), TRUE);
            assert_eq!(SHRemoveDataBlock(slot, 404), FALSE);
            assert_eq!(SHRemoveDataBlock(slot, 24), TRUE);
            let base = slot.read_unaligned();
            assert_eq!(SHFindDataBlock(base, 21), base);
            assert_eq!(SHFindDataBlock(base, 24), base.cast::<u8>().add(20).cast());
            assert_eq!(SHRemoveDataBlock(slot, CONTAINER), TRUE);
            assert!(SHFindDataBlock(slot.read_unaligned(), 24).is_null());
            assert_eq!(SHRemoveDataBlock(slot, 21), TRUE);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(SHRemoveDataBlock(slot, 21), FALSE);
            assert_eq!([output[0], output[9]], [0xa5; 2]);
        }
    }

    #[test]
    fn rejects_bad_headers_and_does_not_mutate_a_truncated_list() {
        unsafe {
            let mut list = null_mut();
            for header in [[7u32, 9], [8, CONTAINER], [u32::MAX, 2]] {
                assert_eq!(SHAddDataBlock(&mut list, header.as_ptr().cast()), FALSE);
                assert!(list.is_null());
            }
            assert_eq!(SHAddDataBlock(null_mut(), ODD.as_ptr().cast()), FALSE);
            assert_eq!(SHAddDataBlock(&mut list, ptr::null()), FALSE);
            assert_eq!(SHAddDataBlock(&mut list, ODD.as_ptr().cast()), TRUE);
            let old = list;
            list.cast::<u32>().add(2).write_unaligned(13); // Inner item overruns outer.
            assert!(SHFindDataBlock(list, 24).is_null());
            assert_eq!(SHRemoveDataBlock(&mut list, 24), FALSE);
            assert_eq!(SHAddDataBlock(&mut list, ALIGNED.as_ptr().cast()), FALSE);
            assert_eq!(list, old);
            SHFreeDataBlockList(list);
            let mut raw = [0u8; 17];
            raw[1..13].copy_from_slice(&ALIGNED);
            let packed = raw.as_mut_ptr().add(1).cast();
            assert_eq!(SHFindDataBlock(packed, 21), packed);
            assert!(SHFindDataBlock(packed, 22).is_null());
        }
    }

    unsafe fn stream_with(bytes: &[u8]) -> LPVOID {
        let mut stream = null_mut();
        assert_eq!(SHCreateStreamWrapper(null_mut(), 0, 0, &mut stream), S_OK);
        if !bytes.is_empty() {
            assert_eq!(
                shcore::IStream_Write(stream, bytes.as_ptr().cast(), bytes.len() as u32),
                S_OK
            );
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
        }
        stream
    }

    #[test]
    fn a_list_never_frees_its_own_output_slot_or_copies_a_truncated_item() {
        unsafe {
            let old = LocalAlloc(LMEM_ZEROINIT, 16);
            assert!(!old.is_null());
            let slot = old.cast::<u8>().add(5).cast::<LPVOID>();
            slot.write_unaligned(old);
            let stream = stream_with(&ALIGNED);
            assert_eq!(SHReadDataBlockList(stream, slot), E_INVALIDARG);
            assert_eq!(SHAddDataBlock(slot, ODD.as_ptr().cast()), FALSE);
            assert_eq!(slot.read_unaligned(), old);
            let mut previous = old;
            assert_eq!(SHReadDataBlockList(old, &mut previous), E_INVALIDARG);
            assert_eq!(previous, old);
            let short = LocalAlloc(LMEM_ZEROINIT, 7);
            assert!(!short.is_null());
            assert_eq!(SHAddDataBlock(short.cast(), ALIGNED.as_ptr().cast()), FALSE);
            assert_eq!(SHReadDataBlockList(stream, short.cast()), E_POINTER);
            assert_eq!(SHReadDataBlockList(short, &mut previous), E_POINTER);
            assert_eq!(previous, old);
            assert_eq!(SHWriteDataBlockList(short, null_mut()), E_POINTER);
            assert!(LocalFree(short).is_null());
            assert_eq!(com_call_release(stream), 0);
            let mut list = null_mut();
            old.cast::<Header>().write_unaligned(Header {
                size: 17,
                signature: 42,
            });
            assert_eq!(SHAddDataBlock(&mut list, old), FALSE);
            assert!(list.is_null());
            assert!(LocalFree(old).is_null());
        }
    }

    #[test]
    fn stream_round_trip_preserves_only_original_headers_and_payloads() {
        unsafe {
            let mut list = null_mut();
            let stream = stream_with(&[]);
            assert_eq!(SHAddDataBlock(&mut list, ODD.as_ptr().cast()), TRUE);
            assert_eq!(SHAddDataBlock(&mut list, ALIGNED.as_ptr().cast()), TRUE);
            assert_eq!(SHWriteDataBlockList(stream, list), S_OK);
            let mut length = 0;
            assert_eq!(shcore::IStream_Size(stream, &mut length), S_OK);
            assert_eq!(length, 25);
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
            let mut bytes = [0xa5u8; 25];
            assert_eq!(
                shcore::IStream_Read(stream, bytes.as_mut_ptr().cast(), 25),
                S_OK
            );
            assert_eq!(&bytes[..9], &ODD);
            assert_eq!(&bytes[9..21], &ALIGNED);
            assert_eq!(&bytes[21..], &[0; 4]);
            assert_eq!(SHRemoveDataBlock(&mut list, 24), TRUE);
            assert_eq!(shcore::IStream_Reset(stream), S_OK);
            assert_eq!(SHReadDataBlockList(stream, &mut list), S_OK);
            assert_eq!(
                SHFindDataBlock(list, 24).cast::<[u8; 9]>().read_unaligned(),
                ODD
            );
            assert_eq!(
                SHFindDataBlock(list, 21)
                    .cast::<[u8; 12]>()
                    .read_unaligned(),
                ALIGNED
            );
            assert_eq!(SHRemoveDataBlock(&mut list, 21), TRUE);
            assert!(SHFindDataBlock(list, 21).is_null());
            SHFreeDataBlockList(list);
            assert_eq!(com_call_release(stream), 0);
        }
    }

    #[test]
    fn stream_tolerates_small_items_and_rewinds_before_oversized_object() {
        unsafe {
            let mut bytes = 7u32.to_le_bytes().to_vec();
            bytes.extend_from_slice(&ODD);
            bytes.extend_from_slice(&0x10000u32.to_le_bytes());
            let stream = stream_with(&bytes);
            let mut list = null_mut();
            assert_eq!(SHReadDataBlockList(stream, &mut list), S_OK);
            assert!(!SHFindDataBlock(list, 24).is_null());
            let mut size = 0u32;
            assert_eq!(
                shcore::IStream_Read(stream, (&mut size as *mut u32).cast(), 4),
                S_OK
            );
            assert_eq!(size, 0x10000);
            assert_eq!(com_call_release(stream), 0);
            let truncated = stream_with(&ALIGNED[..11]);
            assert_eq!(SHReadDataBlockList(truncated, &mut list), S_OK);
            assert!(list.is_null());
            assert_eq!(com_call_release(truncated), 0);
        }
    }

    #[repr(C)]
    struct Writer {
        table: *const usize,
        calls: Vec<u32>,
        result: HRESULT,
        short: bool,
        release: LPVOID,
    }
    unsafe extern "win64" fn write(
        this: *mut Writer,
        _data: LPCVOID,
        count: u32,
        written: *mut u32,
    ) -> HRESULT {
        let writer = &mut *this;
        writer.calls.push(count);
        written.write_unaligned(count.saturating_sub(writer.short as u32));
        if !writer.release.is_null() {
            SHFreeDataBlockList(writer.release);
            writer.release = null_mut();
        }
        writer.result
    }

    #[test]
    fn errors_abort_writes_and_reentrant_release_does_not_lose_remaining_items() {
        unsafe {
            let mut list = null_mut();
            assert_eq!(SHAddDataBlock(&mut list, ODD.as_ptr().cast()), TRUE);
            assert_eq!(SHAddDataBlock(&mut list, ALIGNED.as_ptr().cast()), TRUE);
            let vt = register_vtable([0, 0, 0, 0, write as *const () as usize]);
            let mut writer = Writer {
                table: vt.as_ptr(),
                calls: vec![],
                result: E_FAIL,
                short: false,
                release: null_mut(),
            };
            let stream = (&mut writer as *mut Writer).cast();
            assert_eq!(SHWriteDataBlockList(stream, list), E_FAIL);
            assert_eq!(writer.calls, [9]);
            writer.calls.clear();
            writer.result = S_OK;
            writer.short = true;
            assert_eq!(SHWriteDataBlockList(stream, list), STG_E_MEDIUMFULL);
            assert_eq!(writer.calls, [9]);
            writer.calls.clear();
            writer.short = false;
            writer.release = list;
            assert_eq!(SHWriteDataBlockList(stream, list), S_OK);
            assert_eq!(writer.calls, [9, 12, 4]);
            assert!(writer.release.is_null());
        }
    }
}
