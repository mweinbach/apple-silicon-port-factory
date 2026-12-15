//! `IMFBlockMap` COM client and retail-verified on-disk block serialization
//! for `mf.dll!MFCreateByteCacheFile`.
//!
//! Layout verified statically against retail AMD64 `mfnetcore.dll`
//! `10.0.14393.0` (`ContinueOpenFileHeader` `0x63ac`,
//! `ContinueOpenFreeBlocksTable` `0x630c`, `ContinueOpenSegmentsTable`
//! `0x6248`, `ContinueOpenSegment` `0x5fd4`, `SegTable::GetEntry` `0x5c90`,
//! `U32Table::GetEntry` `0xb730`, `_SetLimits` `0xad81b`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::plugin124::LocalBlockMap;
use crate::com::Guid;
use crate::heap::OutputSpan;
use crate::misc::combase::interface::{InputWatch, MethodWatch};
use crate::misc::mferror::{MF_E_INVALIDREQUEST, MF_E_INVALID_FILE_FORMAT, MF_E_UNEXPECTED};
use crate::misc::mfplat::E_UNEXPECTED;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use super::{
    is_own_object, readable_bytes, safe_release_guest_com, spans_overlap, writable_guest_span,
    HRESULT_ERROR_ACCESS_DENIED, MAX_BLOCK_SIZE, MAX_FREE_BLOCKS, MAX_PAGES_PER_SEGMENT,
    MAX_SEGMENTS, MAX_TABLE_CHAIN_BLOCKS, MIN_BLOCK_SIZE,
};

/// Retail Block 0 magic GUID `{aa7a284b-421e-42a2-9f9b-16fb1621f1bb}`
/// (`mfnetcore.dll` `.rdata` `0xda380`).
pub(super) const BYTE_CACHE_MAGIC: [u8; 16] = [
    0x4b, 0x28, 0x7a, 0xaa, 0x1e, 0x42, 0xa2, 0x42, 0x9f, 0x9b, 0x16, 0xfb, 0x16, 0x21, 0xf1, 0xbb,
];

const HEADER_FLAGS_OFFSET: usize = 0x10;
const HEADER_DIRTY_FLAG: u32 = 1;
const FREE_TABLE_OFFSET: usize = 0x14;
const SEG_TABLE_COUNT_OFFSET: usize = 0x11c;
const SEG_TABLE_NEXT_OFFSET: usize = 0x120;
const SEG_TABLE_ENTRIES_OFFSET: usize = 0x124;
const SEGMENT_ENTRY_SIZE: usize = 0x124;
const U32_TABLE_INLINE_CAP: usize = 0x40;
const MEDIA_BUFFER_SLOTS: [usize; 7] = [1, 2, 3, 4, 5, 6, 7];
const BLOCK_MAP_SLOTS: [usize; 14] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];

#[inline]
fn rd_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn rd_guid(buf: &[u8], off: usize) -> Guid {
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(&buf[off + 8..off + 16]);
    Guid {
        d1: rd_u32(buf, off),
        d2: u16::from_le_bytes([buf[off + 4], buf[off + 5]]),
        d3: u16::from_le_bytes([buf[off + 6], buf[off + 7]]),
        d4,
    }
}

#[inline]
fn wr_guid(buf: &mut [u8], off: usize, g: &Guid) {
    wr_u32(buf, off, g.d1);
    buf[off + 4..off + 6].copy_from_slice(&g.d2.to_le_bytes());
    buf[off + 6..off + 8].copy_from_slice(&g.d3.to_le_bytes());
    buf[off + 8..off + 16].copy_from_slice(&g.d4);
}

#[inline]
fn u32_cont_cap(block_size: usize) -> usize {
    block_size.saturating_sub(4) / 4
}

#[inline]
fn u32_table_capacity(cont_blocks: usize, per_cont: usize) -> usize {
    U32_TABLE_INLINE_CAP.saturating_add(cont_blocks.saturating_mul(per_cont))
}

#[inline]
fn seg_inline_cap(block_size: usize) -> usize {
    block_size.saturating_sub(SEG_TABLE_ENTRIES_OFFSET) / SEGMENT_ENTRY_SIZE
}

#[inline]
fn seg_cont_cap(block_size: usize) -> usize {
    block_size.saturating_sub(4) / SEGMENT_ENTRY_SIZE
}

#[inline]
fn seg_table_capacity(cont_blocks: usize, inline_segs: usize, cont_segs: usize) -> usize {
    inline_segs.saturating_add(cont_blocks.saturating_mul(cont_segs))
}

fn try_zeroed_buf(len: usize) -> Result<Vec<u8>, HRESULT> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    buf.resize(len, 0);
    Ok(buf)
}

#[inline]
fn segment_bounds_valid(
    block_size: usize,
    first_page_offset: u32,
    last_page_valid_bytes: u32,
    page_count: usize,
) -> bool {
    if first_page_offset as usize >= block_size || last_page_valid_bytes as usize > block_size {
        return false;
    }
    if page_count == 0 {
        return last_page_valid_bytes == 0;
    }
    if page_count == 1 && last_page_valid_bytes != 0 && last_page_valid_bytes <= first_page_offset {
        return false;
    }
    true
}

// ============================================================================
// Validated IMFMediaBuffer & IMFBlockMap COM Wrappers
// ============================================================================

/// Owned reference to an `IMFMediaBuffer` returned by a guest/native `IMFBlockMap`.
pub(super) struct BlockBuffer {
    ptr: *mut c_void,
    watch: MethodWatch<7>,
}

unsafe impl Send for BlockBuffer {}
unsafe impl Sync for BlockBuffer {}

impl BlockBuffer {
    unsafe fn from_owned_raw(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_UNEXPECTED);
        }
        if is_own_object(ptr) {
            return Err(E_INVALIDARG);
        }
        // Pin IMFMediaBuffer slots [1..=7] (AddRef, Release, Lock, Unlock,
        // GetCurrentLength, SetCurrentLength, GetMaxLength).
        let watch = match MethodWatch::capture(ptr, MEDIA_BUFFER_SLOTS) {
            Ok(w) => w,
            Err(hr) => {
                safe_release_guest_com(ptr);
                return Err(hr);
            }
        };
        Ok(Self { ptr, watch })
    }

    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    pub(super) unsafe fn read_all(&self, block_size: usize) -> Result<Vec<u8>, HRESULT> {
        if block_size == 0 {
            return Err(E_INVALIDARG);
        }
        let lock_fn = self.watch.target(3)?;
        let _ = self.watch.target(4)?;
        let mut pb: *mut u8 = null_mut();
        let mut max_len: u32 = 0;
        let mut cur_len: u32 = 0;
        let hr = crate::call_guest8(
            lock_fn,
            self.ptr as u64,
            (&mut pb as *mut *mut u8) as u64,
            (&mut max_len as *mut u32) as u64,
            (&mut cur_len as *mut u32) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let max_u = max_len as usize;
        let cur_u = cur_len as usize;
        let pb_addr = pb as usize;
        let copy_res = if pb.is_null()
            || max_u < block_size
            || cur_u > max_u
            || !readable_bytes(pb.cast_const(), block_size)
        {
            Err(E_UNEXPECTED)
        } else {
            match InputWatch::capture(pb_addr, block_size) {
                Ok(payload_watch) => match try_zeroed_buf(block_size) {
                    Err(hr) => Err(hr),
                    Ok(mut out) => {
                        if spans_overlap(pb_addr, block_size, out.as_ptr() as usize, block_size)
                            || !payload_watch.live()
                        {
                            Err(E_UNEXPECTED)
                        } else {
                            std::ptr::copy_nonoverlapping(
                                pb.cast_const(),
                                out.as_mut_ptr(),
                                block_size,
                            );
                            if payload_watch.live() {
                                Ok(out)
                            } else {
                                Err(E_UNEXPECTED)
                            }
                        }
                    }
                },
                Err(_) => Err(E_UNEXPECTED),
            }
        };
        let unlock_res = match self.watch.target(4) {
            Ok(unlock_fn) => {
                let uhr =
                    crate::call_guest8(unlock_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
                if uhr < 0 {
                    Err(uhr)
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e),
        };
        let out = copy_res?;
        unlock_res?;
        Ok(out)
    }

    pub(super) unsafe fn write_slice(
        &self,
        block_size: usize,
        offset: usize,
        src: &[u8],
    ) -> Result<(), HRESULT> {
        if block_size == 0 {
            return Err(E_INVALIDARG);
        }
        let end = offset.checked_add(src.len()).ok_or(E_INVALIDARG)?;
        if end > block_size {
            return Err(E_INVALIDARG);
        }
        let lock_fn = self.watch.target(3)?;
        let _ = self.watch.target(4)?;
        let mut pb: *mut u8 = null_mut();
        let mut max_len: u32 = 0;
        let mut cur_len: u32 = 0;
        let hr = crate::call_guest8(
            lock_fn,
            self.ptr as u64,
            (&mut pb as *mut *mut u8) as u64,
            (&mut max_len as *mut u32) as u64,
            (&mut cur_len as *mut u32) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let max_u = max_len as usize;
        let cur_u = cur_len as usize;
        let pb_addr = pb as usize;
        let vt_overlaps = if self.watch.target(4).is_ok() {
            let vt = self.ptr.cast::<usize>().read_unaligned();
            spans_overlap(pb_addr, block_size, vt, 8 * size_of::<usize>())
        } else {
            true
        };
        let write_res = if pb.is_null()
            || max_u < block_size
            || cur_u > max_u
            || vt_overlaps
            || !writable_guest_span(pb_addr, block_size)
            || spans_overlap(pb_addr, block_size, self.ptr as usize, size_of::<usize>())
            || (!src.is_empty()
                && spans_overlap(pb_addr, block_size, src.as_ptr() as usize, src.len()))
        {
            Err(E_UNEXPECTED)
        } else {
            match OutputSpan::capture(pb_addr, block_size, writable_guest_span) {
                Some(span) => {
                    let published = span.publish(None, || {
                        if !src.is_empty() {
                            std::ptr::copy_nonoverlapping(src.as_ptr(), pb.add(offset), src.len());
                        }
                    });
                    drop(span);
                    if published {
                        Ok(())
                    } else {
                        Err(E_UNEXPECTED)
                    }
                }
                None => Err(E_UNEXPECTED),
            }
        };
        let unlock_res = match self.watch.target(4) {
            Ok(unlock_fn) => {
                let uhr =
                    crate::call_guest8(unlock_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
                if uhr < 0 {
                    Err(uhr)
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e),
        };
        write_res?;
        unlock_res
    }
}

impl Drop for BlockBuffer {
    fn drop(&mut self) {
        unsafe {
            if let Ok(rel_fn) = self.watch.target(2) {
                let _ = crate::call_guest8(rel_fn, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

/// Validated COM handle to a caller-supplied `IMFBlockMap` (14 slots `0..=13`).
pub(super) struct BlockMapClient {
    raw: usize,
    map: LocalBlockMap,
    watch: MethodWatch<14>,
}

impl BlockMapClient {
    pub(super) unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_INVALIDARG);
        }
        if is_own_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let map = LocalBlockMap::pin(ptr)?;
        let watch = MethodWatch::capture(ptr, BLOCK_MAP_SLOTS)?;
        // Take and release the reference against the exact private map. Never
        // dispatch AddRef through a possibly replaced guest COM header.
        map.claim_cache(ptr)?;
        let client = Self {
            raw: ptr as usize,
            map,
            watch,
        };
        for slot in BLOCK_MAP_SLOTS {
            client.watch.target(slot)?;
        }
        Ok(client)
    }

    pub(super) fn is_open(&self) -> bool {
        self.map.is_open()
    }

    pub(super) fn can_write(&self) -> bool {
        self.map.can_write()
    }

    unsafe fn target(&self, slot: usize) -> Result<usize, HRESULT> {
        if !self.map.live(self.raw as *mut c_void) {
            return Err(E_INVALIDARG);
        }
        self.watch.target(slot)
    }

    pub(super) unsafe fn get_block_count(&self) -> Result<u32, HRESULT> {
        let func = self.target(3)?;
        let mut count: u32 = 0;
        let hr = crate::call_guest8(
            func,
            self.raw as u64,
            (&mut count as *mut u32) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Ok(count)
    }

    pub(super) unsafe fn get_block_size(&self) -> Result<u32, HRESULT> {
        let func = self.target(4)?;
        let mut size: u32 = 0;
        let hr = crate::call_guest8(
            func,
            self.raw as u64,
            (&mut size as *mut u32) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        if size < MIN_BLOCK_SIZE || size > MAX_BLOCK_SIZE {
            return Err(E_INVALIDARG);
        }
        Ok(size)
    }

    pub(super) unsafe fn create_block(&self) -> Result<(u32, BlockBuffer), HRESULT> {
        let func = self.target(5)?;
        let mut idx: u32 = 0;
        let mut raw_buf: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            func,
            self.raw as u64,
            (&mut idx as *mut u32) as u64,
            (&mut raw_buf as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            if !raw_buf.is_null() && !is_own_object(raw_buf) {
                safe_release_guest_com(raw_buf);
            }
            return Err(hr);
        }
        let buf = BlockBuffer::from_owned_raw(raw_buf)?;
        Ok((idx, buf))
    }

    pub(super) unsafe fn commit_block(&self, buf: &BlockBuffer) -> Result<(), HRESULT> {
        let func = self.target(7)?;
        let _ = buf.watch.target(2)?;
        let hr = crate::call_guest8(func, self.raw as u64, buf.as_ptr() as u64, 0, 0, 0, 0, 0, 0)
            as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        Ok(())
    }

    pub(super) unsafe fn get_block_unloaded(&self, idx: u32) -> Result<BlockBuffer, HRESULT> {
        let func = self.target(8)?;
        let mut raw_buf: *mut c_void = null_mut();
        let hr = crate::call_guest8(
            func,
            self.raw as u64,
            idx as u64,
            0,
            (&mut raw_buf as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            if !raw_buf.is_null() && !is_own_object(raw_buf) {
                safe_release_guest_com(raw_buf);
            }
            return Err(hr);
        }
        BlockBuffer::from_owned_raw(raw_buf)
    }

    pub(super) unsafe fn load_block(&self, idx: u32) -> Result<BlockBuffer, HRESULT> {
        self.target(9)?;
        BlockBuffer::from_owned_raw(self.map.load(idx)?)
    }

    pub(super) unsafe fn flush(&self) -> Result<(), HRESULT> {
        self.target(11)?;
        self.map.flush()
    }

    pub(super) unsafe fn close(&self) {
        self.map.close();
    }
}

impl Drop for BlockMapClient {
    fn drop(&mut self) {
        let ptr = self.raw as *mut c_void;
        unsafe {
            self.map.release_cache(ptr);
        }
    }
}

// ============================================================================
// Retail On-Disk Metadata Structures & Deserialization / Serialization
// ============================================================================

pub(super) struct LoadedSegment {
    pub(super) id: Guid,
    pub(super) first_page_index: u32,
    pub(super) first_page_offset: u32,
    pub(super) last_page_valid_bytes: u32,
    pub(super) pages: Vec<u32>,
    pub(super) page_cont_blocks: Vec<u32>,
}

pub(super) struct LoadedCacheFile {
    pub(super) free_blocks: Vec<u32>,
    pub(super) free_cont_blocks: Vec<u32>,
    pub(super) seg_cont_blocks: Vec<u32>,
    pub(super) segments: Vec<LoadedSegment>,
}

/// Snapshot of one segment to serialize during `BeginFlush`.
pub(super) struct FlushSegmentSnapshot {
    pub(super) id: Guid,
    pub(super) first_page_index: u32,
    pub(super) first_page_offset: u32,
    pub(super) last_page_valid_bytes: u32,
    pub(super) pages: Vec<u32>,
    pub(super) page_cont_blocks: Vec<u32>,
}

unsafe fn load_u32_table(
    block_map: &BlockMapClient,
    block_size: usize,
    total_blocks: u32,
    header_slice: &[u8],
    max_entries: usize,
    seen_blocks: &mut HashSet<u32>,
) -> Result<(Vec<u32>, Vec<u32>), HRESULT> {
    if header_slice.len() < 8 + U32_TABLE_INLINE_CAP * 4 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let count = rd_u32(header_slice, 0) as usize;
    if count > max_entries {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let mut next_block = rd_u32(header_slice, 4);
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(count)
        .map_err(|_| E_OUTOFMEMORY)?;
    let inline_n = count.min(U32_TABLE_INLINE_CAP);
    for i in 0..inline_n {
        let v = rd_u32(header_slice, 8 + i * 4);
        if v >= total_blocks {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        if v != 0 {
            seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            if !seen_blocks.insert(v) {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
        }
        entries.push(v);
    }

    let mut cont_blocks = Vec::new();
    let per_cont = u32_cont_cap(block_size);
    while entries.len() < count || next_block != 0 {
        if per_cont == 0
            || next_block == 0
            || next_block >= total_blocks
            || cont_blocks.len() >= MAX_TABLE_CHAIN_BLOCKS
        {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        if !seen_blocks.insert(next_block) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        cont_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let buf = block_map.load_block(next_block)?;
        let bytes = buf.read_all(block_size)?;
        cont_blocks.push(next_block);
        next_block = rd_u32(&bytes, 0);
        let take = (count - entries.len()).min(per_cont);
        for i in 0..take {
            let v = rd_u32(&bytes, 4 + i * 4);
            if v >= total_blocks {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
            if v != 0 {
                seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                if !seen_blocks.insert(v) {
                    return Err(MF_E_INVALID_FILE_FORMAT);
                }
            }
            entries.push(v);
        }
    }
    Ok((entries, cont_blocks))
}

/// Creates and commits Block 0 for a brand-new persistent cache file
/// (`cBlocks == 0`, `dwFlags & 1 != 0`).
pub(super) unsafe fn init_new_persistent_header(
    block_map: &BlockMapClient,
    block_size: usize,
) -> Result<(), HRESULT> {
    if block_size < MIN_BLOCK_SIZE as usize || block_size > MAX_BLOCK_SIZE as usize {
        return Err(E_INVALIDARG);
    }
    let (idx, buf0) = block_map.create_block()?;
    if idx != 0 {
        return Err(MF_E_UNEXPECTED);
    }
    let mut raw = try_zeroed_buf(block_size)?;
    raw[0..16].copy_from_slice(&BYTE_CACHE_MAGIC);
    wr_u32(&mut raw, HEADER_FLAGS_OFFSET, HEADER_DIRTY_FLAG);
    buf0.write_slice(block_size, 0, &raw)?;
    block_map.commit_block(&buf0)
}

/// Sets `HEADER_DIRTY_FLAG` in Block 0 and commits it, refusing to mutate the
/// shared block buffer when `map` is closed, tampered, or read-only.
unsafe fn write_dirty_header_flag(
    map: &BlockMapClient,
    buf0: &BlockBuffer,
    block_size: usize,
    flags: u32,
) -> Result<(), HRESULT> {
    map.target(7)?;
    if !map.is_open() {
        return Err(MF_E_INVALIDREQUEST);
    }
    if !map.can_write() {
        return Err(HRESULT_ERROR_ACCESS_DENIED);
    }
    let dirty_flags = (flags | HEADER_DIRTY_FLAG).to_le_bytes();
    buf0.write_slice(block_size, HEADER_FLAGS_OFFSET, &dirty_flags)?;
    if let Err(hr) = map.commit_block(buf0) {
        let _ = buf0.write_slice(block_size, HEADER_FLAGS_OFFSET, &flags.to_le_bytes());
        return Err(hr);
    }
    Ok(())
}

/// Reads an existing Block 0 header, verifies the retail byte-cache magic,
/// sets `HEADER_DIRTY_FLAG`, and commits Block 0 back to `map`.
pub(super) unsafe fn mark_dirty(map: &BlockMapClient, block_size: usize) -> Result<(), HRESULT> {
    if block_size < MIN_BLOCK_SIZE as usize || block_size > MAX_BLOCK_SIZE as usize {
        return Err(E_INVALIDARG);
    }
    if map.get_block_count()? == 0 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let buf0 = map.load_block(0)?;
    let hdr = buf0.read_all(block_size)?;
    if hdr.len() < MIN_BLOCK_SIZE as usize || hdr[0..16] != BYTE_CACHE_MAGIC {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let flags = rd_u32(&hdr, HEADER_FLAGS_OFFSET);
    write_dirty_header_flag(map, &buf0, block_size, flags)
}

/// Reads and validates an existing persistent cache file (`cBlocks > 0`) from
/// `block_map`, mirroring `ContinueOpenFileHeader`,
/// `ContinueOpenFreeBlocksTable`, `ContinueOpenSegmentsTable`, and
/// `ContinueOpenSegment`.
pub(super) unsafe fn load_existing_persistent(
    block_map: &BlockMapClient,
    block_size: usize,
    set_dirty: bool,
) -> Result<LoadedCacheFile, HRESULT> {
    if block_size < MIN_BLOCK_SIZE as usize || block_size > MAX_BLOCK_SIZE as usize {
        return Err(E_INVALIDARG);
    }
    let total_blocks = block_map.get_block_count()?;
    if total_blocks == 0 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }

    let buf0 = block_map.load_block(0)?;
    let hdr = buf0.read_all(block_size)?;
    if hdr.len() < MIN_BLOCK_SIZE as usize || hdr[0..16] != BYTE_CACHE_MAGIC {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let flags = rd_u32(&hdr, HEADER_FLAGS_OFFSET);
    if (flags & HEADER_DIRTY_FLAG) != 0 {
        // Retail ContinueOpenFileHeader (0x65e4..0x663f): rejects dirty header.
        return Err(MF_E_INVALID_FILE_FORMAT);
    }

    let mut seen_blocks = HashSet::new();
    seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    seen_blocks.insert(0u32);

    let (mut free_blocks, free_cont_blocks) = load_u32_table(
        block_map,
        block_size,
        total_blocks,
        &hdr[FREE_TABLE_OFFSET..FREE_TABLE_OFFSET + 8 + U32_TABLE_INLINE_CAP * 4],
        MAX_FREE_BLOCKS,
        &mut seen_blocks,
    )?;
    // Keep only non-zero reusable block indices (0 marks an already-reused slot).
    free_blocks.retain(|&b| b != 0);

    let seg_count = rd_u32(&hdr, SEG_TABLE_COUNT_OFFSET) as usize;
    if seg_count > MAX_SEGMENTS {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    let mut seg_next = rd_u32(&hdr, SEG_TABLE_NEXT_OFFSET);
    let inline_segs = seg_inline_cap(block_size);
    let cont_segs = seg_cont_cap(block_size);

    let mut raw_entries: Vec<[u8; SEGMENT_ENTRY_SIZE]> = Vec::new();
    if raw_entries.try_reserve_exact(seg_count).is_err() {
        return Err(E_OUTOFMEMORY);
    }

    let take_inline = seg_count.min(inline_segs);
    for i in 0..take_inline {
        let off = SEG_TABLE_ENTRIES_OFFSET + i * SEGMENT_ENTRY_SIZE;
        let mut rec = [0u8; SEGMENT_ENTRY_SIZE];
        rec.copy_from_slice(&hdr[off..off + SEGMENT_ENTRY_SIZE]);
        raw_entries.push(rec);
    }

    let mut seg_cont_blocks = Vec::new();
    while raw_entries.len() < seg_count || seg_next != 0 {
        if cont_segs == 0
            || seg_next == 0
            || seg_next >= total_blocks
            || seg_cont_blocks.len() >= MAX_TABLE_CHAIN_BLOCKS
        {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        if !seen_blocks.insert(seg_next) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        seg_cont_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let cbuf = block_map.load_block(seg_next)?;
        let cbytes = cbuf.read_all(block_size)?;
        seg_cont_blocks.push(seg_next);
        seg_next = rd_u32(&cbytes, 0);
        let take = (seg_count - raw_entries.len()).min(cont_segs);
        for i in 0..take {
            let off = 4 + i * SEGMENT_ENTRY_SIZE;
            let mut rec = [0u8; SEGMENT_ENTRY_SIZE];
            rec.copy_from_slice(&cbytes[off..off + SEGMENT_ENTRY_SIZE]);
            raw_entries.push(rec);
        }
    }

    let mut segments = Vec::new();
    segments
        .try_reserve_exact(raw_entries.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut seen_ids = HashSet::new();
    seen_ids
        .try_reserve(raw_entries.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for rec in &raw_entries {
        let id = rd_guid(rec, 0);
        if !seen_ids.insert(id) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        let first_page_index = rd_u32(rec, 0x10);
        let first_page_offset = rd_u32(rec, 0x14);
        let last_page_valid_bytes = rd_u32(rec, 0x18);
        let page_count = rd_u32(rec, 0x1c) as usize;
        // Retail mfnetcore.dll 10.0.14393.0 _SetLimits (RVA 0xad81b) permits
        // last_page_valid_bytes == block_size when a segment ends on a block boundary.
        // Sparse segments may have page_count >= total_blocks when unallocated holes are 0;
        // enforce total_blocks against the nonzero allocated page count below.
        if page_count > MAX_PAGES_PER_SEGMENT
            || !segment_bounds_valid(
                block_size,
                first_page_offset,
                last_page_valid_bytes,
                page_count,
            )
        {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        let (pages, page_cont_blocks) = load_u32_table(
            block_map,
            block_size,
            total_blocks,
            &rec[0x1c..SEGMENT_ENTRY_SIZE],
            MAX_PAGES_PER_SEGMENT,
            &mut seen_blocks,
        )?;
        let nonzero_pages = pages.iter().filter(|&&b| b != 0).count();
        if nonzero_pages >= total_blocks as usize {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        segments.push(LoadedSegment {
            id,
            first_page_index,
            first_page_offset,
            last_page_valid_bytes,
            pages,
            page_cont_blocks,
        });
    }

    if set_dirty {
        write_dirty_header_flag(block_map, &buf0, block_size, flags)?;
    }

    Ok(LoadedCacheFile {
        free_blocks,
        free_cont_blocks,
        seg_cont_blocks,
        segments,
    })
}

/// Allocates a block from `free_blocks` or `block_map.create_block()` and zeroes it.
pub(super) unsafe fn alloc_zeroed_block(
    block_map: &BlockMapClient,
    block_size: usize,
    free_blocks: &mut Vec<u32>,
) -> Result<(u32, BlockBuffer), HRESULT> {
    if let Some(reused) = free_blocks.pop() {
        let zeros = match try_zeroed_buf(block_size) {
            Ok(z) => z,
            Err(hr) => {
                free_blocks.push(reused);
                return Err(hr);
            }
        };
        match block_map
            .get_block_unloaded(reused)
            .and_then(|buf| buf.write_slice(block_size, 0, &zeros).map(|()| buf))
        {
            Ok(buf) => return Ok((reused, buf)),
            Err(hr) => {
                free_blocks.push(reused);
                return Err(hr);
            }
        }
    }
    block_map.create_block()
}

unsafe fn alloc_cont_block(
    block_map: &BlockMapClient,
    block_size: usize,
    free_blocks: &mut Vec<u32>,
    fresh: &mut Vec<u32>,
) -> Result<(u32, BlockBuffer), HRESULT> {
    if !free_blocks.is_empty() {
        return alloc_zeroed_block(block_map, block_size, free_blocks);
    }
    fresh.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    let (idx, buf) = block_map.create_block()?;
    if idx == 0 {
        return Err(MF_E_UNEXPECTED);
    }
    fresh.push(idx);
    Ok((idx, buf))
}

unsafe fn ensure_cont_blocks(
    block_map: &BlockMapClient,
    block_size: usize,
    free_blocks: &mut Vec<u32>,
    cont: &mut Vec<u32>,
    needed: usize,
    fresh: &mut Vec<u32>,
) -> Result<(), HRESULT> {
    if needed > MAX_TABLE_CHAIN_BLOCKS {
        return Err(E_OUTOFMEMORY);
    }
    while cont.len() > needed {
        if cont.last().copied().is_some_and(|old| old != 0) && free_blocks.len() < MAX_FREE_BLOCKS {
            free_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        }
        if let Some(old) = cont.pop() {
            if old != 0 && free_blocks.len() < MAX_FREE_BLOCKS {
                free_blocks.push(old);
            }
        }
    }
    while cont.len() < needed {
        cont.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let (idx, _buf) = alloc_cont_block(block_map, block_size, free_blocks, fresh)?;
        if idx == 0 {
            return Err(MF_E_UNEXPECTED);
        }
        cont.push(idx);
    }
    Ok(())
}

fn validate_persistent_block_layout(
    total_blocks: Option<u32>,
    free_blocks: &[u32],
    free_cont_blocks: &[u32],
    seg_cont_blocks: &[u32],
    segments: &[FlushSegmentSnapshot],
) -> Result<(), HRESULT> {
    let mut seen_blocks = HashSet::new();
    seen_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    seen_blocks.insert(0u32);

    let check_unique_nonzero = |seen: &mut HashSet<u32>, blk: u32| -> Result<(), HRESULT> {
        if blk == 0 || total_blocks.is_some_and(|tb| blk >= tb) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        seen.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        if !seen.insert(blk) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        Ok(())
    };

    for &blk in free_blocks {
        check_unique_nonzero(&mut seen_blocks, blk)?;
    }
    for &blk in free_cont_blocks {
        check_unique_nonzero(&mut seen_blocks, blk)?;
    }
    for &blk in seg_cont_blocks {
        check_unique_nonzero(&mut seen_blocks, blk)?;
    }
    for seg in segments {
        for &blk in &seg.page_cont_blocks {
            check_unique_nonzero(&mut seen_blocks, blk)?;
        }
        for &blk in &seg.pages {
            if blk != 0 {
                check_unique_nonzero(&mut seen_blocks, blk)?;
            }
        }
    }
    Ok(())
}

unsafe fn write_u32_table_cont(
    block_map: &BlockMapClient,
    block_size: usize,
    entries: &[u32],
    cont_blocks: &[u32],
    inline_dst: &mut [u8],
) -> Result<(), HRESULT> {
    let per_cont = u32_cont_cap(block_size);
    if inline_dst.len() < 8 + U32_TABLE_INLINE_CAP * 4 || per_cont == 0 {
        return Err(E_INVALIDARG);
    }
    if cont_blocks.len() > MAX_TABLE_CHAIN_BLOCKS {
        return Err(E_OUTOFMEMORY);
    }
    if entries.len() > u32_table_capacity(cont_blocks.len(), per_cont) {
        return Err(MF_E_UNEXPECTED);
    }
    let count_u32 = u32::try_from(entries.len()).map_err(|_| E_OUTOFMEMORY)?;

    inline_dst.fill(0);
    wr_u32(inline_dst, 0, count_u32);
    wr_u32(inline_dst, 4, cont_blocks.first().copied().unwrap_or(0));
    let inline_n = entries.len().min(U32_TABLE_INLINE_CAP);
    for (i, &v) in entries.iter().take(inline_n).enumerate() {
        wr_u32(inline_dst, 8 + i * 4, v);
    }

    let mut pos = inline_n;
    let mut raw = if cont_blocks.is_empty() {
        Vec::new()
    } else {
        try_zeroed_buf(block_size)?
    };
    for (ci, &blk_idx) in cont_blocks.iter().enumerate() {
        if blk_idx == 0 {
            return Err(MF_E_UNEXPECTED);
        }
        if ci > 0 {
            raw.fill(0);
        }
        let next = cont_blocks.get(ci + 1).copied().unwrap_or(0);
        wr_u32(&mut raw, 0, next);
        let take = entries.len().saturating_sub(pos).min(per_cont);
        for i in 0..take {
            wr_u32(&mut raw, 4 + i * 4, entries[pos + i]);
        }
        pos += take;
        let buf = block_map.get_block_unloaded(blk_idx)?;
        buf.write_slice(block_size, 0, &raw)?;
        block_map.commit_block(&buf)?;
    }
    if pos != entries.len() {
        return Err(MF_E_UNEXPECTED);
    }
    Ok(())
}

/// Serializes all persistent control tables (each segment's `PageBlockTable`,
/// `SegmentsTable`, `FreeBlocksTable`, and clean Block 0 header with
/// `dwHeaderFlags = 0`), flushes all data and continuation blocks before
/// publishing clean Block 0, and records every newly created continuation
/// block index (excluding recycled `free_blocks`) into `fresh` so callers can
/// reclaim them on failure.
pub(super) unsafe fn commit_tracked(
    block_map: &BlockMapClient,
    block_size: usize,
    free_blocks: &mut Vec<u32>,
    free_cont_blocks: &mut Vec<u32>,
    seg_cont_blocks: &mut Vec<u32>,
    segments: &mut [FlushSegmentSnapshot],
    fresh: &mut Vec<u32>,
) -> Result<(), HRESULT> {
    if block_size < MIN_BLOCK_SIZE as usize || block_size > MAX_BLOCK_SIZE as usize {
        return Err(E_INVALIDARG);
    }
    let per_u32_cont = u32_cont_cap(block_size);
    let inline_segs = seg_inline_cap(block_size);
    let cont_segs = seg_cont_cap(block_size);
    if per_u32_cont == 0 || inline_segs == 0 || cont_segs == 0 {
        return Err(E_INVALIDARG);
    }
    if segments.len() > MAX_SEGMENTS {
        return Err(E_OUTOFMEMORY);
    }
    let mut seen_ids = HashSet::new();
    seen_ids
        .try_reserve(segments.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for seg in segments.iter() {
        if !seen_ids.insert(seg.id) {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        if !segment_bounds_valid(
            block_size,
            seg.first_page_offset,
            seg.last_page_valid_bytes,
            seg.pages.len(),
        ) {
            return Err(E_INVALIDARG);
        }
        if seg.pages.len() > MAX_PAGES_PER_SEGMENT {
            return Err(E_OUTOFMEMORY);
        }
    }
    validate_persistent_block_layout(
        None,
        free_blocks,
        free_cont_blocks,
        seg_cont_blocks,
        segments,
    )?;

    // 1. Ensure continuation blocks for every segment's page table.
    for seg in segments.iter_mut() {
        let overflow = seg.pages.len().saturating_sub(U32_TABLE_INLINE_CAP);
        let needed = overflow.div_ceil(per_u32_cont);
        ensure_cont_blocks(
            block_map,
            block_size,
            free_blocks,
            &mut seg.page_cont_blocks,
            needed,
            fresh,
        )?;
    }

    // 2. Ensure continuation blocks for the segments table.
    let seg_overflow = segments.len().saturating_sub(inline_segs);
    let seg_needed = seg_overflow.div_ceil(cont_segs);
    ensure_cont_blocks(
        block_map,
        block_size,
        free_blocks,
        seg_cont_blocks,
        seg_needed,
        fresh,
    )?;

    // 3. Size continuation blocks for FreeBlocksTable monotonically with no fixed pass cap:
    //    - Grow one block at a time while free_blocks.len() exceeds current table capacity.
    //    - Shrink only while returning one continuation block (+1 free entry) still fits
    //      within the reduced capacity and MAX_FREE_BLOCKS (prevents 65-free / boundary
    //      oscillation where popping 1 gives 64 free + 1 cont and shrinking returns 65 + 0).
    while free_blocks.len() > u32_table_capacity(free_cont_blocks.len(), per_u32_cont) {
        if free_cont_blocks.len() >= MAX_TABLE_CHAIN_BLOCKS {
            return Err(E_OUTOFMEMORY);
        }
        free_cont_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let (idx, _buf) = alloc_cont_block(block_map, block_size, free_blocks, fresh)?;
        if idx == 0 {
            return Err(MF_E_UNEXPECTED);
        }
        free_cont_blocks.push(idx);
    }
    while !free_cont_blocks.is_empty()
        && free_blocks.len() < MAX_FREE_BLOCKS
        && free_blocks.len() + 1 <= u32_table_capacity(free_cont_blocks.len() - 1, per_u32_cont)
    {
        free_blocks.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        let Some(old) = free_cont_blocks.pop() else {
            break;
        };
        if old != 0 {
            free_blocks.push(old);
        }
    }

    // Verify all capacities, limits, and disjointness before writing any control block
    // so every emitted metadata table is guaranteed to reopen cleanly.
    let total_blocks = block_map.get_block_count()?;
    if total_blocks == 0 {
        return Err(MF_E_INVALID_FILE_FORMAT);
    }
    if free_cont_blocks.len() > MAX_TABLE_CHAIN_BLOCKS
        || free_blocks.len() > MAX_FREE_BLOCKS
        || seg_cont_blocks.len() > MAX_TABLE_CHAIN_BLOCKS
    {
        return Err(E_OUTOFMEMORY);
    }
    if free_blocks.len() > u32_table_capacity(free_cont_blocks.len(), per_u32_cont)
        || segments.len() > seg_table_capacity(seg_cont_blocks.len(), inline_segs, cont_segs)
    {
        return Err(MF_E_UNEXPECTED);
    }
    for seg in segments.iter() {
        if seg.page_cont_blocks.len() > MAX_TABLE_CHAIN_BLOCKS
            || seg.pages.len() > MAX_PAGES_PER_SEGMENT
        {
            return Err(E_OUTOFMEMORY);
        }
        let nonzero_pages = seg.pages.iter().filter(|&&b| b != 0).count();
        if seg.pages.len() > u32_table_capacity(seg.page_cont_blocks.len(), per_u32_cont)
            || nonzero_pages >= total_blocks as usize
        {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
    }
    validate_persistent_block_layout(
        Some(total_blocks),
        free_blocks,
        free_cont_blocks,
        seg_cont_blocks,
        segments,
    )?;

    // 4. Encode all SegmentEntry records and commit every segment's page continuation blocks.
    let mut encoded_segs = Vec::new();
    encoded_segs
        .try_reserve_exact(segments.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    for seg in segments.iter() {
        let mut rec = [0u8; SEGMENT_ENTRY_SIZE];
        wr_guid(&mut rec, 0, &seg.id);
        wr_u32(&mut rec, 0x10, seg.first_page_index);
        wr_u32(&mut rec, 0x14, seg.first_page_offset);
        wr_u32(&mut rec, 0x18, seg.last_page_valid_bytes);
        write_u32_table_cont(
            block_map,
            block_size,
            &seg.pages,
            &seg.page_cont_blocks,
            &mut rec[0x1c..SEGMENT_ENTRY_SIZE],
        )?;
        encoded_segs.push(rec);
    }

    // 5. Commit SegmentsTable continuation blocks.
    let mut seg_pos = encoded_segs.len().min(inline_segs);
    let mut seg_raw = if seg_cont_blocks.is_empty() {
        Vec::new()
    } else {
        try_zeroed_buf(block_size)?
    };
    for (ci, &blk_idx) in seg_cont_blocks.iter().enumerate() {
        if ci > 0 {
            seg_raw.fill(0);
        }
        let next = seg_cont_blocks.get(ci + 1).copied().unwrap_or(0);
        wr_u32(&mut seg_raw, 0, next);
        let take = encoded_segs.len().saturating_sub(seg_pos).min(cont_segs);
        for i in 0..take {
            let off = 4 + i * SEGMENT_ENTRY_SIZE;
            seg_raw[off..off + SEGMENT_ENTRY_SIZE].copy_from_slice(&encoded_segs[seg_pos + i]);
        }
        seg_pos += take;
        let buf = block_map.get_block_unloaded(blk_idx)?;
        buf.write_slice(block_size, 0, &seg_raw)?;
        block_map.commit_block(&buf)?;
    }
    if seg_pos != encoded_segs.len() {
        return Err(MF_E_UNEXPECTED);
    }

    // 6. Build Block 0 (magic + clean dwHeaderFlags=0 + FreeBlocksTable + inline SegmentsTable).
    let mut hdr = try_zeroed_buf(block_size)?;
    hdr[0..16].copy_from_slice(&BYTE_CACHE_MAGIC);
    wr_u32(&mut hdr, HEADER_FLAGS_OFFSET, 0);
    write_u32_table_cont(
        block_map,
        block_size,
        free_blocks,
        free_cont_blocks,
        &mut hdr[FREE_TABLE_OFFSET..FREE_TABLE_OFFSET + 8 + U32_TABLE_INLINE_CAP * 4],
    )?;
    wr_u32(&mut hdr, SEG_TABLE_COUNT_OFFSET, encoded_segs.len() as u32);
    wr_u32(
        &mut hdr,
        SEG_TABLE_NEXT_OFFSET,
        seg_cont_blocks.first().copied().unwrap_or(0),
    );
    let take_inline = encoded_segs.len().min(inline_segs);
    for (i, rec) in encoded_segs.iter().take(take_inline).enumerate() {
        let off = SEG_TABLE_ENTRIES_OFFSET + i * SEGMENT_ENTRY_SIZE;
        hdr[off..off + SEGMENT_ENTRY_SIZE].copy_from_slice(rec);
    }

    // Flush all data and continuation blocks before publishing clean Block 0.
    block_map.flush()?;

    let buf0 = block_map.get_block_unloaded(0)?;
    buf0.write_slice(block_size, 0, &hdr)?;
    block_map.commit_block(&buf0)
}

const _: () = assert!(size_of::<Guid>() == 16);
const _: () = assert!(SEG_TABLE_ENTRIES_OFFSET + SEGMENT_ENTRY_SIZE == MIN_BLOCK_SIZE as usize);

#[cfg(test)]
pub(super) unsafe fn commit_persistent_metadata(
    block_map: &BlockMapClient,
    block_size: usize,
    free_blocks: &mut Vec<u32>,
    free_cont_blocks: &mut Vec<u32>,
    seg_cont_blocks: &mut Vec<u32>,
    segments: &mut [FlushSegmentSnapshot],
) -> Result<(), HRESULT> {
    let mut fresh = Vec::new();
    commit_tracked(
        block_map,
        block_size,
        free_blocks,
        free_cont_blocks,
        seg_cont_blocks,
        segments,
        &mut fresh,
    )
}

#[cfg(test)]
mod tests;
