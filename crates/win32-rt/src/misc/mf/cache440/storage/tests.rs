//! Serial native unit tests for `cache440::storage` (`IMFBlockMap` client,
//! on-disk metadata serialization/validation, free-table boundary convergence,
//! `mark_dirty`, and COM/payload safety).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::com::{com_add_ref, com_call_release, com_release, guid, qi_helper, ComObj};
use crate::com::{register_vtable_once, ComPtr};
use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
use crate::misc::mf::MFCreateFileBlockMap;
use crate::misc::mfplat::{IID_IMFMediaBuffer, MFShutdown, MFStartup};
use crate::types::{E_NOTIMPL, E_POINTER, S_OK};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::super::MFCreateByteCacheFile;

static SERIAL: Mutex<()> = Mutex::new(());
static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

const MF_VERSION: u32 = 0x0002_0070;
const PAGE_STRIDE: usize = 0x4000;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

struct MfGuard;

impl MfGuard {
    unsafe fn start() -> Self {
        let hr = MFStartup(MF_VERSION, 0);
        assert_eq!(hr, S_OK, "MFStartup failed: {hr:#x}");
        Self
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct TempDirFixture {
    root: std::path::PathBuf,
    win_prefix: String,
    _mount: crate::path::tests::ScopedMountGuard,
}

impl TempDirFixture {
    fn new(tag: &str) -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let unique = format!("mf-cache440-storage-{tag}-{}-{seq}", std::process::id());
        let root = std::env::temp_dir().join(&unique);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let win_prefix = format!("W:\\{unique}");
        let mount = crate::path::tests::scoped_mount_for_test(&win_prefix, &root);
        Self {
            root,
            win_prefix,
            _mount: mount,
        }
    }

    fn wide_path(&self, name: &str) -> Vec<u16> {
        let mut units: Vec<u16> = format!("{}\\{name}", self.win_prefix)
            .encode_utf16()
            .collect();
        units.push(0);
        units
    }
}

impl Drop for TempDirFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct GuardPages {
    pair: *mut u8,
    ro: *mut u8,
}

impl GuardPages {
    unsafe fn new() -> Self {
        let pair = VirtualAlloc(
            null_mut(),
            PAGE_STRIDE * 2,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        )
        .cast::<u8>();
        assert!(!pair.is_null());
        let mut old = 0u32;
        assert_ne!(
            VirtualProtect(
                pair.add(PAGE_STRIDE).cast(),
                PAGE_STRIDE,
                PAGE_NOACCESS,
                &mut old
            ),
            0
        );
        let ro =
            VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE).cast::<u8>();
        assert!(!ro.is_null());
        assert_ne!(
            VirtualProtect(ro.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
            0
        );
        Self { pair, ro }
    }

    unsafe fn noaccess(&self) -> *mut u8 {
        self.pair.add(PAGE_STRIDE)
    }

    unsafe fn straddling_guard(&self, block_size: usize) -> *mut u8 {
        let half = (block_size / 2).max(1);
        self.pair.add(PAGE_STRIDE - half)
    }
}

impl Drop for GuardPages {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.pair.cast(), 0, MEM_RELEASE);
            let _ = VirtualFree(self.ro.cast(), 0, MEM_RELEASE);
        }
    }
}

unsafe fn open_block_map(
    path_w: &[u16],
    block_size: u32,
    disposition: u32,
) -> (ComPtr, BlockMapClient) {
    let mut raw: *mut c_void = null_mut();
    let hr = MFCreateFileBlockMap(
        block_size,
        path_w.as_ptr(),
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        disposition,
        FILE_ATTRIBUTE_NORMAL,
        &mut raw,
    );
    assert_eq!(hr, S_OK, "MFCreateFileBlockMap failed: {hr:#x}");
    let ptr = ComPtr::from_raw(raw).unwrap();
    let client = BlockMapClient::retain(ptr.as_ptr()).expect("BlockMapClient::retain");
    (ptr, client)
}

unsafe fn alloc_n_blocks(client: &BlockMapClient, count: usize) -> Vec<u32> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (idx, _buf) = client.create_block().expect("create_block");
        out.push(idx);
    }
    out
}

#[test]
fn last_page_valid_bytes_equal_block_size_accepted_and_over_rejected() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("last-page-valid");
        let path_w = fx.wide_path("bounds.bin");
        let block_size = MIN_BLOCK_SIZE as usize;
        let seg_id = guid("22222222-3333-4444-8555-666666666666");

        {
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            init_new_persistent_header(&client, block_size).unwrap();
            let data_blocks = alloc_n_blocks(&client, 2);

            let mut free_blocks = Vec::new();
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: block_size as u32,
                pages: vec![data_blocks[0]],
                page_cont_blocks: Vec::new(),
            }];
            free_blocks.push(data_blocks[1]);

            commit_persistent_metadata(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
            )
            .expect("commit with last_page_valid_bytes == block_size");
            client.flush().unwrap();
            client.close();
        }

        // Reopen from disk via async BeginGetBlock path and confirm == block_size accepted.
        let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
        let loaded = load_existing_persistent(&client2, block_size, false)
            .expect("reopen with last_page_valid_bytes == block_size");
        assert_eq!(loaded.segments.len(), 1);
        assert_eq!(loaded.segments[0].id, seg_id);
        assert_eq!(loaded.segments[0].last_page_valid_bytes, block_size as u32);

        // Corrupt last_page_valid_bytes to block_size + 1 -> must fail with MF_E_INVALID_FILE_FORMAT.
        let buf0 = client2.load_block(0).unwrap();
        let over = ((block_size + 1) as u32).to_le_bytes();
        buf0.write_slice(block_size, SEG_TABLE_ENTRIES_OFFSET + 0x18, &over)
            .unwrap();
        client2.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client2, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // Restore last_page_valid_bytes, corrupt first_page_offset to == block_size -> must fail.
        let exact = (block_size as u32).to_le_bytes();
        buf0.write_slice(block_size, SEG_TABLE_ENTRIES_OFFSET + 0x18, &exact)
            .unwrap();
        buf0.write_slice(block_size, SEG_TABLE_ENTRIES_OFFSET + 0x14, &exact)
            .unwrap();
        client2.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client2, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );
    }
}

#[test]
fn free_table_boundaries_no_oscillation_and_reopen_roundtrip() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("free-bounds");
        let block_size = MIN_BLOCK_SIZE as usize;
        let per_cont = u32_cont_cap(block_size);
        assert_eq!(per_cont, 145);

        // 1. 65 free + 0 cont -> pops 1 cont block -> stabilizes at 64 free + 1 cont and reopens.
        {
            let path_w = fx.wide_path("free65.bin");
            let expected: BTreeSet<u32>;
            {
                let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
                init_new_persistent_header(&client, block_size).unwrap();
                let all_blocks = alloc_n_blocks(&client, U32_TABLE_INLINE_CAP + 1);
                expected = all_blocks.iter().copied().collect();

                let mut free_blocks = all_blocks;
                let mut free_cont = Vec::new();
                let mut seg_cont = Vec::new();
                let mut segs = Vec::new();

                commit_persistent_metadata(
                    &client,
                    block_size,
                    &mut free_blocks,
                    &mut free_cont,
                    &mut seg_cont,
                    &mut segs,
                )
                .expect("commit 65 free + 0 cont");
                assert_eq!(free_blocks.len(), U32_TABLE_INLINE_CAP);
                assert_eq!(free_cont.len(), 1);
                client.flush().unwrap();
                client.close();
            }

            // Reopen from disk and verify all 65 blocks (64 free + 1 cont) are preserved.
            let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
            let loaded = load_existing_persistent(&client2, block_size, false)
                .expect("reopen 65 free boundary");
            assert_eq!(loaded.free_blocks.len(), U32_TABLE_INLINE_CAP);
            assert_eq!(loaded.free_cont_blocks.len(), 1);
            let got: BTreeSet<u32> = loaded
                .free_blocks
                .iter()
                .chain(loaded.free_cont_blocks.iter())
                .copied()
                .collect();
            assert_eq!(got, expected);

            // Re-committing 64 free + 1 cont must NOT shrink (64 + 1 > 64).
            let mut fb2 = loaded.free_blocks;
            let mut fc2 = loaded.free_cont_blocks;
            let mut seg_cont = Vec::new();
            let mut segs = Vec::new();
            commit_persistent_metadata(
                &client2,
                block_size,
                &mut fb2,
                &mut fc2,
                &mut seg_cont,
                &mut segs,
            )
            .expect("re-commit 64 free + 1 cont");
            assert_eq!(fb2.len(), U32_TABLE_INLINE_CAP);
            assert_eq!(fc2.len(), 1);

            // Consuming 1 free block (63 free + 1 cont) DOES shrink to 64 free + 0 cont (63 + 1 <= 64).
            let popped = fb2.pop().unwrap();
            assert_eq!(fb2.len(), U32_TABLE_INLINE_CAP - 1);
            commit_persistent_metadata(
                &client2,
                block_size,
                &mut fb2,
                &mut fc2,
                &mut seg_cont,
                &mut segs,
            )
            .expect("shrink 63 free + 1 cont -> 64 free + 0 cont");
            assert_eq!(fb2.len(), U32_TABLE_INLINE_CAP);
            assert!(fc2.is_empty());
            assert!(!fb2.contains(&popped));

            let loaded_shrunk = load_existing_persistent(&client2, block_size, false)
                .expect("reopen shrunk 64 free + 0 cont");
            assert_eq!(loaded_shrunk.free_blocks.len(), U32_TABLE_INLINE_CAP);
            assert!(loaded_shrunk.free_cont_blocks.is_empty());
        }

        // 2. Multi-continuation growth (> 4 passes) and full shrink (> 4 passes) + reopen.
        {
            let path_w = fx.wide_path("free_multi.bin");
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            init_new_persistent_header(&client, block_size).unwrap();
            let count = U32_TABLE_INLINE_CAP + 6 * per_cont + 1; // 935 blocks -> needs 6 cont blocks
            let all_blocks = alloc_n_blocks(&client, count);
            let expected: BTreeSet<u32> = all_blocks.iter().copied().collect();

            let mut free_blocks = all_blocks;
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = Vec::new();

            commit_persistent_metadata(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
            )
            .expect("commit 935 free + 0 cont (> 4 grow passes)");
            assert_eq!(free_cont.len(), 6);
            assert_eq!(free_blocks.len(), count - 6);
            assert!(free_blocks.len() <= u32_table_capacity(free_cont.len(), per_cont));
            assert!(free_blocks.len() + 1 > u32_table_capacity(free_cont.len() - 1, per_cont));

            let loaded = load_existing_persistent(&client, block_size, false)
                .expect("reopen multi-continuation free table");
            assert_eq!(loaded.free_cont_blocks.len(), 6);
            assert_eq!(loaded.free_blocks.len(), count - 6);
            let got: BTreeSet<u32> = loaded
                .free_blocks
                .iter()
                .chain(loaded.free_cont_blocks.iter())
                .copied()
                .collect();
            assert_eq!(got, expected);

            // Second-boundary check: cap(1) = 209 -> 208 free + 2 cont shrinks to 209 free + 1 cont.
            let mut fb_b = loaded.free_blocks[..(U32_TABLE_INLINE_CAP + per_cont - 1)].to_vec();
            let mut fc_b = loaded.free_cont_blocks[..2].to_vec();
            commit_persistent_metadata(
                &client,
                block_size,
                &mut fb_b,
                &mut fc_b,
                &mut seg_cont,
                &mut segs,
            )
            .expect("shrink at cap(1) boundary");
            assert_eq!(fb_b.len(), U32_TABLE_INLINE_CAP + per_cont);
            assert_eq!(fc_b.len(), 1);
            assert!(load_existing_persistent(&client, block_size, false).is_ok());

            // Shrink all 6 cont blocks (> 4 shrink passes) down to 0 cont blocks.
            let mut fb_small = loaded.free_blocks[..10].to_vec();
            let mut fc_six = loaded.free_cont_blocks;
            commit_persistent_metadata(
                &client,
                block_size,
                &mut fb_small,
                &mut fc_six,
                &mut seg_cont,
                &mut segs,
            )
            .expect("shrink 6 cont blocks -> 0");
            assert!(fc_six.is_empty());
            assert_eq!(fb_small.len(), 16);
            let reopened_small = load_existing_persistent(&client, block_size, false)
                .expect("reopen after 6-block shrink");
            assert_eq!(reopened_small.free_blocks.len(), 16);
            assert!(reopened_small.free_cont_blocks.is_empty());
        }
    }
}

#[test]
fn rejects_corrupt_aliasing_and_repeated_blocks() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("aliasing");
        let path_w = fx.wide_path("alias.bin");
        let block_size = MIN_BLOCK_SIZE as usize;
        let seg_a = guid("aaaaaaaa-1111-4222-8333-444444444444");
        let seg_b = guid("bbbbbbbb-1111-4222-8333-444444444444");

        let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
        init_new_persistent_header(&client, block_size).unwrap();
        let blks = alloc_n_blocks(&client, 4);

        // 1. commit_persistent_metadata rejects duplicate free blocks and free/page aliasing.
        let mut dup_free = vec![blks[0], blks[0]];
        let mut fc = Vec::new();
        let mut sc = Vec::new();
        let mut no_segs = Vec::new();
        assert_eq!(
            commit_persistent_metadata(
                &client,
                block_size,
                &mut dup_free,
                &mut fc,
                &mut sc,
                &mut no_segs
            ),
            Err(MF_E_INVALID_FILE_FORMAT)
        );

        let mut alias_free = vec![blks[0]];
        let mut segs_alias = vec![FlushSegmentSnapshot {
            id: seg_a,
            first_page_index: 0,
            first_page_offset: 0,
            last_page_valid_bytes: 16,
            pages: vec![blks[0]],
            page_cont_blocks: Vec::new(),
        }];
        assert_eq!(
            commit_persistent_metadata(
                &client,
                block_size,
                &mut alias_free,
                &mut fc,
                &mut sc,
                &mut segs_alias
            ),
            Err(MF_E_INVALID_FILE_FORMAT)
        );

        // 2. Write a valid clean header, then inject on-disk corruption cases and verify load rejects each.
        let mut valid_free = vec![blks[0], blks[1]];
        let mut valid_segs = vec![FlushSegmentSnapshot {
            id: seg_a,
            first_page_index: 0,
            first_page_offset: 0,
            last_page_valid_bytes: 16,
            pages: vec![blks[2]],
            page_cont_blocks: Vec::new(),
        }];
        commit_persistent_metadata(
            &client,
            block_size,
            &mut valid_free,
            &mut fc,
            &mut sc,
            &mut valid_segs,
        )
        .expect("valid commit");
        let buf0 = client.load_block(0).unwrap();
        let baseline = buf0.read_all(block_size).unwrap();

        // 2a. Duplicate entry inside FreeBlocksTable ([blks[0], blks[0]]).
        let mut raw = baseline.clone();
        wr_u32(&mut raw, FREE_TABLE_OFFSET + 8 + 4, blks[0]);
        buf0.write_slice(block_size, 0, &raw).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // 2b. Free block aliases segment data page (blks[2]).
        let mut raw = baseline.clone();
        wr_u32(&mut raw, FREE_TABLE_OFFSET + 8, blks[2]);
        buf0.write_slice(block_size, 0, &raw).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // 2c. Duplicate page within same segment ([blks[2], blks[2]]).
        let mut raw = baseline.clone();
        wr_u32(&mut raw, SEG_TABLE_ENTRIES_OFFSET + 0x1c, 2);
        wr_u32(&mut raw, SEG_TABLE_ENTRIES_OFFSET + 0x24 + 4, blks[2]);
        buf0.write_slice(block_size, 0, &raw).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // 2d. Free table trailing next_block aliases inline free entry (blks[0]).
        let mut raw = baseline.clone();
        wr_u32(&mut raw, FREE_TABLE_OFFSET + 4, blks[0]);
        buf0.write_slice(block_size, 0, &raw).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // 2e. Trailing cyclic next_block (blks[3] -> blks[3]) with count == 2.
        let buf3 = client.get_block_unloaded(blks[3]).unwrap();
        let mut cont_cycle = vec![0u8; block_size];
        wr_u32(&mut cont_cycle, 0, blks[3]);
        buf3.write_slice(block_size, 0, &cont_cycle).unwrap();
        client.commit_block(&buf3).unwrap();
        let mut raw = baseline.clone();
        wr_u32(&mut raw, FREE_TABLE_OFFSET + 4, blks[3]);
        buf0.write_slice(block_size, 0, &raw).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // 2f. Cross-segment aliased page (need larger block size for 2 inline segments).
        let path_w2 = fx.wide_path("alias_cross.bin");
        let bs2 = 4096usize;
        let (_map2, client2) = open_block_map(&path_w2, bs2 as u32, CREATE_ALWAYS);
        init_new_persistent_header(&client2, bs2).unwrap();
        let b2 = alloc_n_blocks(&client2, 2);
        let mut f2 = Vec::new();
        let mut fc2 = Vec::new();
        let mut sc2 = Vec::new();
        let mut two_segs = vec![
            FlushSegmentSnapshot {
                id: seg_a,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: 8,
                pages: vec![b2[0]],
                page_cont_blocks: Vec::new(),
            },
            FlushSegmentSnapshot {
                id: seg_b,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: 8,
                pages: vec![b2[1]],
                page_cont_blocks: Vec::new(),
            },
        ];
        commit_persistent_metadata(&client2, bs2, &mut f2, &mut fc2, &mut sc2, &mut two_segs)
            .expect("valid two-segment commit");
        let hdr2_buf = client2.load_block(0).unwrap();
        let mut hdr2 = hdr2_buf.read_all(bs2).unwrap();
        wr_u32(
            &mut hdr2,
            SEG_TABLE_ENTRIES_OFFSET + SEGMENT_ENTRY_SIZE + 0x24,
            b2[0],
        );
        hdr2_buf.write_slice(bs2, 0, &hdr2).unwrap();
        client2.commit_block(&hdr2_buf).unwrap();
        assert_eq!(
            load_existing_persistent(&client2, bs2, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );
    }
}

#[test]
fn mark_dirty_reads_valid_header_sets_dirty_bit_and_rejects_invalid() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("mark-dirty");
        let path_w = fx.wide_path("dirty.bin");
        let block_size = MIN_BLOCK_SIZE as usize;

        let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);

        // Empty map (0 blocks) -> MF_E_INVALID_FILE_FORMAT.
        assert_eq!(
            mark_dirty(&client, block_size),
            Err(MF_E_INVALID_FILE_FORMAT)
        );
        // Invalid block size -> E_INVALIDARG.
        assert_eq!(mark_dirty(&client, block_size - 1), Err(E_INVALIDARG));

        // Create and flush a clean header (dwHeaderFlags == 0).
        init_new_persistent_header(&client, block_size).unwrap();
        let mut free_blocks = Vec::new();
        let mut free_cont = Vec::new();
        let mut seg_cont = Vec::new();
        let mut segs = Vec::new();
        commit_persistent_metadata(
            &client,
            block_size,
            &mut free_blocks,
            &mut free_cont,
            &mut seg_cont,
            &mut segs,
        )
        .unwrap();
        assert!(load_existing_persistent(&client, block_size, false).is_ok());

        // mark_dirty sets HEADER_DIRTY_FLAG and commits Block 0.
        assert_eq!(mark_dirty(&client, block_size), Ok(()));
        let buf0 = client.load_block(0).unwrap();
        let hdr = buf0.read_all(block_size).unwrap();
        assert_eq!(
            rd_u32(&hdr, HEADER_FLAGS_OFFSET) & HEADER_DIRTY_FLAG,
            HEADER_DIRTY_FLAG
        );
        assert_eq!(
            load_existing_persistent(&client, block_size, false).err(),
            Some(MF_E_INVALID_FILE_FORMAT)
        );

        // Corrupt magic -> mark_dirty rejects without clobbering flags.
        let mut bad = hdr;
        bad[0] ^= 0xff;
        wr_u32(&mut bad, HEADER_FLAGS_OFFSET, 0);
        buf0.write_slice(block_size, 0, &bad).unwrap();
        client.commit_block(&buf0).unwrap();
        assert_eq!(
            mark_dirty(&client, block_size),
            Err(MF_E_INVALID_FILE_FORMAT)
        );
        let after = buf0.read_all(block_size).unwrap();
        assert_eq!(rd_u32(&after, HEADER_FLAGS_OFFSET), 0);
    }
}

struct MockBufferState {
    ptr: AtomicUsize,
    max_len: AtomicUsize,
    cur_len: AtomicUsize,
    unlocks: AtomicUsize,
    alt_calls: AtomicUsize,
}

type MockBuffer = ComObj<MockBufferState>;

unsafe extern "win64" fn mock_buf_qi(
    this: *mut MockBuffer,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMFMediaBuffer])
}

unsafe extern "win64" fn mock_buf_lock(
    this: *mut MockBuffer,
    ppb: *mut *mut u8,
    pmax: *mut u32,
    pcur: *mut u32,
) -> HRESULT {
    let st = ComObj::inner(this);
    ppb.write_unaligned(st.ptr.load(Ordering::Acquire) as *mut u8);
    pmax.write_unaligned(st.max_len.load(Ordering::Acquire) as u32);
    pcur.write_unaligned(st.cur_len.load(Ordering::Acquire) as u32);
    S_OK
}

unsafe extern "win64" fn mock_buf_unlock(this: *mut MockBuffer) -> HRESULT {
    ComObj::inner(this).unlocks.fetch_add(1, Ordering::AcqRel);
    S_OK
}

unsafe extern "win64" fn mock_buf_get_len(this: *mut MockBuffer, out: *mut u32) -> HRESULT {
    out.write_unaligned(ComObj::inner(this).max_len.load(Ordering::Acquire) as u32);
    S_OK
}

unsafe extern "win64" fn mock_buf_set_len(_this: *mut MockBuffer, _len: u32) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mock_buf_alt_lock(
    this: *mut MockBuffer,
    _ppb: *mut *mut u8,
    _pmax: *mut u32,
    _pcur: *mut u32,
) -> HRESULT {
    ComObj::inner(this).alt_calls.fetch_add(1, Ordering::AcqRel);
    S_OK
}

fn mock_buf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mock_buf_qi as *const () as usize,
            com_add_ref::<MockBufferState> as *const () as usize,
            com_release::<MockBufferState> as *const () as usize,
            mock_buf_lock as *const () as usize,
            mock_buf_unlock as *const () as usize,
            mock_buf_get_len as *const () as usize,
            mock_buf_set_len as *const () as usize,
            mock_buf_get_len as *const () as usize,
        ]
    })
}

fn mock_buf_alt_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mock_buf_qi as *const () as usize,
            com_add_ref::<MockBufferState> as *const () as usize,
            com_release::<MockBufferState> as *const () as usize,
            mock_buf_alt_lock as *const () as usize,
            mock_buf_unlock as *const () as usize,
            mock_buf_get_len as *const () as usize,
            mock_buf_set_len as *const () as usize,
            mock_buf_get_len as *const () as usize,
        ]
    })
}

#[test]
fn block_buffer_rejects_own_object_guard_overlap_and_vtable_swap() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let gp = GuardPages::new();
        let block_size = MIN_BLOCK_SIZE as usize;

        // 1. BlockBuffer::from_owned_raw rejects cache440's own COM object.
        let mut own_file: *mut c_void = null_mut();
        assert_eq!(MFCreateByteCacheFile(null_mut(), &mut own_file), S_OK);
        let own_guard = ComPtr::from_raw(own_file).unwrap();
        assert_eq!(
            BlockBuffer::from_owned_raw(own_guard.as_ptr()).err(),
            Some(E_INVALIDARG)
        );

        // 2. Guard/RO/own-header/src-overlap checks on BlockBuffer::write_slice and read_all.
        let raw = ComObj::new(
            mock_buf_vtable(),
            MockBufferState {
                ptr: AtomicUsize::new(gp.ro as usize),
                max_len: AtomicUsize::new(block_size),
                cur_len: AtomicUsize::new(block_size),
                unlocks: AtomicUsize::new(0),
                alt_calls: AtomicUsize::new(0),
            },
        );
        let buf = BlockBuffer::from_owned_raw(raw.cast()).expect("from_owned_raw");
        let payload = vec![0xAAu8; 32];

        // 2a. Read-only page rejected by write_slice, still calls Unlock.
        assert_eq!(buf.write_slice(block_size, 0, &payload), Err(E_UNEXPECTED));
        assert_eq!(ComObj::inner(raw).unlocks.load(Ordering::Acquire), 1);

        // 2b. Guard-page straddling rejected by both write_slice and read_all.
        let straddle = gp.straddling_guard(block_size);
        ComObj::inner(raw)
            .ptr
            .store(straddle as usize, Ordering::Release);
        assert_eq!(buf.write_slice(block_size, 0, &payload), Err(E_UNEXPECTED));
        assert_eq!(buf.read_all(block_size).err(), Some(E_UNEXPECTED));
        assert_eq!(ComObj::inner(raw).unlocks.load(Ordering::Acquire), 3);

        // 2c. NOACCESS page rejected.
        ComObj::inner(raw)
            .ptr
            .store(gp.noaccess() as usize, Ordering::Release);
        assert_eq!(buf.write_slice(block_size, 0, &payload), Err(E_UNEXPECTED));
        assert_eq!(buf.read_all(block_size).err(), Some(E_UNEXPECTED));

        // 2d. Overlap with live cache440 COM header rejected by writable_guest_span.
        ComObj::inner(raw)
            .ptr
            .store(own_guard.as_ptr() as usize, Ordering::Release);
        assert_eq!(buf.write_slice(block_size, 0, &payload), Err(E_UNEXPECTED));

        // 2e. Overlap between pb and src rejected (avoids copy_nonoverlapping UB).
        let mut backing = vec![0u8; block_size];
        ComObj::inner(raw)
            .ptr
            .store(backing.as_mut_ptr() as usize, Ordering::Release);
        assert_eq!(
            buf.write_slice(block_size, 0, &backing[..16]),
            Err(E_UNEXPECTED)
        );

        // 2f. Valid writable buffer succeeds for write_slice + read_all.
        assert_eq!(buf.write_slice(block_size, 8, &payload), Ok(()));
        let read_back = buf.read_all(block_size).expect("read_all");
        assert_eq!(&read_back[8..8 + payload.len()], payload.as_slice());

        // 3. MethodWatch catches vtable swap and never invokes the swapped slot.
        (*raw).vtbl = mock_buf_alt_vtable();
        assert_eq!(buf.read_all(block_size).err(), Some(E_POINTER));
        assert_eq!(buf.write_slice(block_size, 0, &payload), Err(E_POINTER));
        assert_eq!(ComObj::inner(raw).alt_calls.load(Ordering::Acquire), 0);

        // Restore original vtable so Drop releases cleanly.
        (*raw).vtbl = mock_buf_vtable();
        drop(buf);
        drop(own_guard);
    }
}

#[test]
fn sparse_pages_exceeding_total_blocks_roundtrip_and_nonzero_limit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("sparse-pages");
        let block_size = MIN_BLOCK_SIZE as usize;
        let seg_id = guid("33333333-4444-4555-8666-777777777777");

        // 1. All-sparse segment (total_blocks == 1, page_count == 3, nonzero_pages == 0).
        {
            let path_w = fx.wide_path("all_sparse.bin");
            {
                let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
                init_new_persistent_header(&client, block_size).unwrap();
                assert_eq!(client.get_block_count().unwrap(), 1);

                let mut free_blocks = Vec::new();
                let mut free_cont = Vec::new();
                let mut seg_cont = Vec::new();
                let mut segs = vec![FlushSegmentSnapshot {
                    id: seg_id,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 32,
                    pages: vec![0, 0, 0],
                    page_cont_blocks: Vec::new(),
                }];
                let mut fresh = Vec::new();
                commit_tracked(
                    &client,
                    block_size,
                    &mut free_blocks,
                    &mut free_cont,
                    &mut seg_cont,
                    &mut segs,
                    &mut fresh,
                )
                .expect("commit all-sparse segment with page_count > total_blocks");
                assert!(fresh.is_empty());
                client.flush().unwrap();
                client.close();
            }

            let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
            let loaded = load_existing_persistent(&client2, block_size, false)
                .expect("reopen all-sparse segment");
            assert_eq!(loaded.segments.len(), 1);
            assert_eq!(loaded.segments[0].pages, vec![0, 0, 0]);
        }

        // 2. Inline sparse segment (total_blocks == 2, page_count == 10, nonzero_pages == 1).
        {
            let path_w = fx.wide_path("inline_sparse.bin");
            let pages;
            {
                let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
                init_new_persistent_header(&client, block_size).unwrap();
                let data_blocks = alloc_n_blocks(&client, 1);
                assert_eq!(client.get_block_count().unwrap(), 2);

                let mut p = vec![0u32; 10];
                p[9] = data_blocks[0];
                pages = p;
                let mut free_blocks = Vec::new();
                let mut free_cont = Vec::new();
                let mut seg_cont = Vec::new();
                let mut segs = vec![FlushSegmentSnapshot {
                    id: seg_id,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 128,
                    pages: pages.clone(),
                    page_cont_blocks: Vec::new(),
                }];
                let mut fresh = Vec::new();
                commit_tracked(
                    &client,
                    block_size,
                    &mut free_blocks,
                    &mut free_cont,
                    &mut seg_cont,
                    &mut segs,
                    &mut fresh,
                )
                .expect("commit inline sparse segment");
                assert!(fresh.is_empty());
                client.flush().unwrap();
                client.close();
            }

            let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
            let loaded = load_existing_persistent(&client2, block_size, false)
                .expect("reopen inline sparse segment");
            assert_eq!(loaded.segments.len(), 1);
            assert_eq!(loaded.segments[0].pages, pages);
        }

        // 3. Continuation-backed sparse segment (page_count == 70 >> total_blocks == 3).
        {
            let path_w = fx.wide_path("cont_sparse.bin");
            let pages;
            let expected_cont;
            {
                let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
                init_new_persistent_header(&client, block_size).unwrap();
                let data_blocks = alloc_n_blocks(&client, 1);

                let mut p = vec![0u32; U32_TABLE_INLINE_CAP + 6];
                p[U32_TABLE_INLINE_CAP + 5] = data_blocks[0];
                pages = p;
                let mut free_blocks = Vec::new();
                let mut free_cont = Vec::new();
                let mut seg_cont = Vec::new();
                let mut segs = vec![FlushSegmentSnapshot {
                    id: seg_id,
                    first_page_index: 2,
                    first_page_offset: 16,
                    last_page_valid_bytes: 64,
                    pages: pages.clone(),
                    page_cont_blocks: Vec::new(),
                }];
                let mut fresh = Vec::new();
                commit_tracked(
                    &client,
                    block_size,
                    &mut free_blocks,
                    &mut free_cont,
                    &mut seg_cont,
                    &mut segs,
                    &mut fresh,
                )
                .expect("commit continuation-backed sparse segment");
                assert_eq!(fresh.len(), 1);
                assert_eq!(segs[0].page_cont_blocks, fresh);
                assert_eq!(client.get_block_count().unwrap(), 3);
                expected_cont = fresh;
                client.flush().unwrap();
                client.close();
            }

            let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
            let loaded = load_existing_persistent(&client2, block_size, false)
                .expect("reopen continuation-backed sparse segment");
            assert_eq!(loaded.segments.len(), 1);
            assert_eq!(loaded.segments[0].pages, pages);
            assert_eq!(loaded.segments[0].page_cont_blocks, expected_cont);
        }
    }
}

#[test]
fn rejects_malformed_empty_and_single_page_lengths() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("malformed-lengths");
        let path_w = fx.wide_path("lengths.bin");
        let block_size = MIN_BLOCK_SIZE as usize;
        let seg_id = guid("44444444-5555-4666-8777-888888888888");

        let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
        init_new_persistent_header(&client, block_size).unwrap();
        let blks = alloc_n_blocks(&client, 1);

        let mut fc = Vec::new();
        let mut sc = Vec::new();
        let mut fresh = Vec::new();

        // 1. commit_tracked rejects malformed empty segments (pages.is_empty() && last_page_valid_bytes != 0).
        for (first_off, last_valid) in [(0u32, 1u32), (32u32, 64u32)] {
            let mut fb = vec![blks[0]];
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 0,
                first_page_offset: first_off,
                last_page_valid_bytes: last_valid,
                pages: Vec::new(),
                page_cont_blocks: Vec::new(),
            }];
            assert_eq!(
                commit_tracked(
                    &client, block_size, &mut fb, &mut fc, &mut sc, &mut segs, &mut fresh
                ),
                Err(E_INVALIDARG)
            );
        }

        // 2. commit_tracked rejects malformed 1-page segments (last_page_valid_bytes <= first_page_offset).
        for (first_off, last_valid) in [(64u32, 32u32), (64u32, 64u32)] {
            let mut fb = Vec::new();
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 0,
                first_page_offset: first_off,
                last_page_valid_bytes: last_valid,
                pages: vec![blks[0]],
                page_cont_blocks: Vec::new(),
            }];
            assert_eq!(
                commit_tracked(
                    &client, block_size, &mut fb, &mut fc, &mut sc, &mut segs, &mut fresh
                ),
                Err(E_INVALIDARG)
            );
        }

        // 3. Valid empty segment with non-zero first_page_offset (trimmed to empty) roundtrips.
        {
            let mut fb = vec![blks[0]];
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 1,
                first_page_offset: 32,
                last_page_valid_bytes: 0,
                pages: Vec::new(),
                page_cont_blocks: Vec::new(),
            }];
            commit_tracked(
                &client, block_size, &mut fb, &mut fc, &mut sc, &mut segs, &mut fresh,
            )
            .expect("valid trimmed-to-empty segment");
            let loaded = load_existing_persistent(&client, block_size, false)
                .expect("reload trimmed-to-empty segment");
            assert_eq!(loaded.segments[0].first_page_offset, 32);
            assert_eq!(loaded.segments[0].last_page_valid_bytes, 0);
            assert!(loaded.segments[0].pages.is_empty());

            // Corrupt on-disk empty segment to last_page_valid_bytes = 1 -> rejected on load.
            let buf0 = client.load_block(0).unwrap();
            let mut raw = buf0.read_all(block_size).unwrap();
            wr_u32(&mut raw, SEG_TABLE_ENTRIES_OFFSET + 0x18, 1);
            buf0.write_slice(block_size, 0, &raw).unwrap();
            client.commit_block(&buf0).unwrap();
            assert_eq!(
                load_existing_persistent(&client, block_size, false).err(),
                Some(MF_E_INVALID_FILE_FORMAT)
            );
        }

        // 4. Valid 1-page segments (last > first, and last == 0 full-page) roundtrip,
        //    while corrupted on-disk 1-page lengths (last < first, last == first) fail load.
        for (first_off, last_valid) in [(64u32, 65u32), (64u32, 0u32)] {
            let mut fb = Vec::new();
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 0,
                first_page_offset: first_off,
                last_page_valid_bytes: last_valid,
                pages: vec![blks[0]],
                page_cont_blocks: Vec::new(),
            }];
            commit_tracked(
                &client, block_size, &mut fb, &mut fc, &mut sc, &mut segs, &mut fresh,
            )
            .expect("valid 1-page segment");
            let loaded = load_existing_persistent(&client, block_size, false)
                .expect("reload valid 1-page segment");
            assert_eq!(loaded.segments[0].first_page_offset, first_off);
            assert_eq!(loaded.segments[0].last_page_valid_bytes, last_valid);
        }

        let buf0 = client.load_block(0).unwrap();
        let baseline = buf0.read_all(block_size).unwrap();
        for bad_last in [32u32, 64u32] {
            let mut raw = baseline.clone();
            wr_u32(&mut raw, SEG_TABLE_ENTRIES_OFFSET + 0x14, 64);
            wr_u32(&mut raw, SEG_TABLE_ENTRIES_OFFSET + 0x18, bad_last);
            buf0.write_slice(block_size, 0, &raw).unwrap();
            client.commit_block(&buf0).unwrap();
            assert_eq!(
                load_existing_persistent(&client, block_size, false).err(),
                Some(MF_E_INVALID_FILE_FORMAT)
            );
        }
    }
}

#[test]
fn large_allocation_fallibility_returns_out_of_memory() {
    assert_eq!(try_zeroed_buf(usize::MAX), Err(E_OUTOFMEMORY));
    assert_eq!(try_zeroed_buf(isize::MAX as usize), Err(E_OUTOFMEMORY));
    assert_eq!(try_zeroed_buf(0), Ok(Vec::new()));
    assert_eq!(try_zeroed_buf(16), Ok(vec![0u8; 16]));
}

#[test]
fn commit_tracked_flushes_data_and_cont_blocks_before_clean_block_zero() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("flush-order");
        let path_w = fx.wide_path("order.bin");
        let disk_path = fx.root.join("order.bin");
        let block_size = MIN_BLOCK_SIZE as usize;
        let seg_id = guid("55555555-6666-4777-8888-999999999999");

        {
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            let map_block_size = client.get_block_size().unwrap() as usize;
            init_new_persistent_header(&client, block_size).unwrap();
            client.flush().unwrap();

            // Pin Block 0, a dirty data block, and a pre-allocated continuation block
            // so on_buffer_released cannot write them back behind commit_tracked's back.
            let _pin0 = client.load_block(0).unwrap();
            let (data_idx, data_buf) = client.create_block().unwrap();
            let pattern = vec![0x5Au8; block_size];
            data_buf.write_slice(block_size, 0, &pattern).unwrap();
            client.commit_block(&data_buf).unwrap();

            let (cont_idx, _cont_pin) = client.create_block().unwrap();

            let mut pages = vec![0u32; U32_TABLE_INLINE_CAP + 1];
            pages[U32_TABLE_INLINE_CAP] = data_idx;
            let mut free_blocks = Vec::new();
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_id,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: 64,
                pages,
                page_cont_blocks: vec![cont_idx],
            }];
            let mut fresh = Vec::new();

            commit_tracked(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
                &mut fresh,
            )
            .expect("commit_tracked");
            assert!(fresh.is_empty());

            // BEFORE caller's final flush: data + continuation blocks must already be
            // flushed to disk, while Block 0 on disk must still carry HEADER_DIRTY_FLAG.
            let mid_disk = std::fs::read(&disk_path).unwrap();
            assert!(mid_disk.len() >= 3 * map_block_size);
            assert_eq!(
                rd_u32(&mid_disk, HEADER_FLAGS_OFFSET) & HEADER_DIRTY_FLAG,
                HEADER_DIRTY_FLAG,
                "Block 0 must remain dirty on disk until caller's final flush"
            );
            let data_off = (data_idx as usize) * map_block_size;
            assert_eq!(
                &mid_disk[data_off..data_off + block_size],
                pattern.as_slice(),
                "data block must be flushed before committing clean Block 0"
            );
            let cont_off = (cont_idx as usize) * map_block_size;
            assert_eq!(
                rd_u32(&mid_disk, cont_off + 4),
                data_idx,
                "continuation block must be flushed before committing clean Block 0"
            );

            // Caller's final flush publishes clean Block 0 to disk.
            client.flush().unwrap();
            let final_disk = std::fs::read(&disk_path).unwrap();
            assert_eq!(rd_u32(&final_disk, HEADER_FLAGS_OFFSET), 0);

            drop(data_buf);
            drop(_cont_pin);
            drop(_pin0);
            client.close();
        }

        let (_map2, client2) = open_block_map(&path_w, MIN_BLOCK_SIZE, OPEN_EXISTING);
        let loaded = load_existing_persistent(&client2, block_size, false)
            .expect("reopen after ordered flush");
        assert_eq!(loaded.segments.len(), 1);
        assert_eq!(loaded.segments[0].pages.len(), U32_TABLE_INLINE_CAP + 1);
    }
}

#[test]
fn commit_tracked_records_only_fresh_cont_blocks_on_success_and_failure() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("fresh-tracking");
        let block_size = MIN_BLOCK_SIZE as usize;
        let per_cont = u32_cont_cap(block_size);
        let seg_a = guid("66666666-1111-4222-8333-444444444444");
        let seg_b = guid("77777777-1111-4222-8333-444444444444");

        // 1. Success with mixed recycled + freshly created continuation blocks:
        //    `fresh` contains ONLY the newly created block, not the recycled old block.
        {
            let path_w = fx.wide_path("mixed_ok.bin");
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            init_new_persistent_header(&client, block_size).unwrap();
            let pre = alloc_n_blocks(&client, 2);
            let data_blk = pre[0];
            let old_free = pre[1];

            let mut pages = vec![0u32; U32_TABLE_INLINE_CAP + per_cont + 1];
            pages[U32_TABLE_INLINE_CAP + per_cont] = data_blk;
            let mut free_blocks = vec![old_free];
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = vec![FlushSegmentSnapshot {
                id: seg_a,
                first_page_index: 0,
                first_page_offset: 0,
                last_page_valid_bytes: 16,
                pages,
                page_cont_blocks: Vec::new(),
            }];
            let mut fresh = Vec::new();

            commit_tracked(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
                &mut fresh,
            )
            .expect("commit mixed recycled + fresh cont blocks");
            assert!(free_blocks.is_empty());
            assert_eq!(segs[0].page_cont_blocks.len(), 2);
            assert!(segs[0].page_cont_blocks.contains(&old_free));
            assert_eq!(fresh.len(), 1);
            assert_ne!(fresh[0], old_free);
            assert!(segs[0].page_cont_blocks.contains(&fresh[0]));
        }

        // 2. Failure after allocating both page-cont and seg-cont fresh blocks:
        //    `fresh` records every newly created block (excluding recycled old_free),
        //    and recycling `fresh` into original free_blocks allows a clean retry with zero leaks.
        {
            let path_w = fx.wide_path("mixed_fail.bin");
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            init_new_persistent_header(&client, block_size).unwrap();
            let pre = alloc_n_blocks(&client, 2);
            let data_blk = pre[0];
            let old_free = pre[1];

            let mut pages_a = vec![0u32; U32_TABLE_INLINE_CAP + per_cont + 1];
            pages_a[U32_TABLE_INLINE_CAP + per_cont] = data_blk;
            let mut free_blocks = vec![old_free];
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = vec![
                FlushSegmentSnapshot {
                    id: seg_a,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 16,
                    pages: pages_a.clone(),
                    page_cont_blocks: Vec::new(),
                },
                FlushSegmentSnapshot {
                    id: seg_b,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 16,
                    // Out-of-range block fails post-allocation total_blocks validation.
                    pages: vec![9999],
                    page_cont_blocks: Vec::new(),
                },
            ];
            let mut fresh = Vec::new();

            let err = commit_tracked(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
                &mut fresh,
            );
            assert_eq!(err, Err(MF_E_INVALID_FILE_FORMAT));
            // 1 fresh page_cont block (2nd of seg_a; 1st reused old_free) + 1 fresh seg_cont block.
            assert_eq!(fresh.len(), 2);
            assert!(!fresh.contains(&old_free));
            let unique_fresh: BTreeSet<u32> = fresh.iter().copied().collect();
            assert_eq!(unique_fresh.len(), 2);
            let total_after_fail = client.get_block_count().unwrap();
            assert!(fresh.iter().all(|&b| b != 0 && b < total_after_fail));

            // Simulate parent recycling `fresh` into original `free_blocks` and retrying cleanly.
            let mut retry_free = vec![old_free];
            retry_free.extend_from_slice(&fresh);
            let mut retry_fc = Vec::new();
            let mut retry_sc = Vec::new();
            let mut retry_segs = vec![
                FlushSegmentSnapshot {
                    id: seg_a,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 16,
                    pages: pages_a,
                    page_cont_blocks: Vec::new(),
                },
                FlushSegmentSnapshot {
                    id: seg_b,
                    first_page_index: 0,
                    first_page_offset: 0,
                    last_page_valid_bytes: 0,
                    pages: Vec::new(),
                    page_cont_blocks: Vec::new(),
                },
            ];
            let mut retry_fresh = Vec::new();
            commit_tracked(
                &client,
                block_size,
                &mut retry_free,
                &mut retry_fc,
                &mut retry_sc,
                &mut retry_segs,
                &mut retry_fresh,
            )
            .expect("retry after recycling fresh blocks");
            assert!(
                retry_fresh.is_empty(),
                "all blocks should be reused without allocating new ones"
            );
            assert_eq!(client.get_block_count().unwrap(), total_after_fail);
            client.flush().unwrap();
            assert!(load_existing_persistent(&client, block_size, false).is_ok());
        }
    }
}

#[test]
fn block_map_client_is_open_close_and_drop_survive_vtable_tampering() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("client-tamper");

        // 1. Untampered is_open / close / non-double-release Drop.
        {
            let path_w = fx.wide_path("normal.bin");
            let (map_ptr, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            assert!(client.is_open());
            client.close();
            assert!(!client.is_open());
            drop(client);
            // Dropping client must release exactly 1 ref (not double-release map_ptr).
            assert_eq!(com_call_release(map_ptr.into_raw()), 0);
        }

        // 2. Tampered COM header vtable: close() still closes via LocalBlockMap::close
        //    and Drop still releases via LocalBlockMap::release_pinned without leaking or double-releasing.
        {
            let path_w = fx.wide_path("tampered.bin");
            let (map_ptr, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            assert!(client.is_open());

            let hdr = map_ptr.as_ptr().cast::<usize>();
            let orig_vtbl = hdr.read_unaligned();
            hdr.write_unaligned(mock_buf_vtable() as usize);

            // Regular COM dispatch detects tampering.
            assert_eq!(client.get_block_count(), Err(E_INVALIDARG));
            assert!(client.is_open());

            // close() still closes the pinned LocalBlockMap even when tampered.
            client.close();
            assert!(!client.is_open());

            // Drop releases the pinned COM ref even while tampered (refs 2 -> 1).
            drop(client);

            // Restore original vtable so map_ptr's final Release observes refs 1 -> 0.
            hdr.write_unaligned(orig_vtbl);
            assert_eq!(com_call_release(map_ptr.into_raw()), 0);
        }
    }
}

#[test]
fn mark_dirty_on_read_only_map_returns_access_denied_without_dirtying_block_zero() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _mf = MfGuard::start();
        let fx = TempDirFixture::new("mark-dirty-ro");
        let path_w = fx.wide_path("clean_ro.bin");
        let block_size = MIN_BLOCK_SIZE as usize;

        // Seed a clean flushed persistent Block 0 on disk.
        {
            let (_map, client) = open_block_map(&path_w, MIN_BLOCK_SIZE, CREATE_ALWAYS);
            init_new_persistent_header(&client, block_size).unwrap();
            let mut free_blocks = Vec::new();
            let mut free_cont = Vec::new();
            let mut seg_cont = Vec::new();
            let mut segs = Vec::new();
            commit_persistent_metadata(
                &client,
                block_size,
                &mut free_blocks,
                &mut free_cont,
                &mut seg_cont,
                &mut segs,
            )
            .unwrap();
            client.flush().unwrap();
            client.close();
        }

        // Reopen strictly read-only and pin Block 0 so the shared BlockData stays resident.
        let mut raw_ro: *mut c_void = null_mut();
        assert_eq!(
            MFCreateFileBlockMap(
                MIN_BLOCK_SIZE,
                path_w.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                &mut raw_ro,
            ),
            S_OK
        );
        let ro_map = ComPtr::from_raw(raw_ro).unwrap();
        let ro_client = BlockMapClient::retain(ro_map.as_ptr()).expect("retain read-only map");
        let pinned_buf0 = ro_client.load_block(0).expect("load clean block 0");
        let before = pinned_buf0.read_all(block_size).unwrap();
        assert_eq!(&before[0..16], &BYTE_CACHE_MAGIC);
        assert_eq!(rd_u32(&before, HEADER_FLAGS_OFFSET), 0);

        // mark_dirty must reject with ERROR_ACCESS_DENIED without mutating the shared Block 0 buffer.
        assert_eq!(
            mark_dirty(&ro_client, block_size),
            Err(HRESULT_ERROR_ACCESS_DENIED)
        );
        let after_mark = pinned_buf0.read_all(block_size).unwrap();
        assert_eq!(rd_u32(&after_mark, HEADER_FLAGS_OFFSET), 0);

        // load_existing_persistent(..., set_dirty = true) must likewise fail without dirtying Block 0.
        assert_eq!(
            load_existing_persistent(&ro_client, block_size, true).err(),
            Some(HRESULT_ERROR_ACCESS_DENIED)
        );
        let after_load_dirty = pinned_buf0.read_all(block_size).unwrap();
        assert_eq!(rd_u32(&after_load_dirty, HEADER_FLAGS_OFFSET), 0);

        // A clean read-only load must still succeed against the pinned Block 0 and on-disk bytes.
        assert!(load_existing_persistent(&ro_client, block_size, false).is_ok());
        let disk = std::fs::read(fx.root.join("clean_ro.bin")).unwrap();
        assert_eq!(rd_u32(&disk, HEADER_FLAGS_OFFSET), 0);

        drop(pinned_buf0);
        ro_client.close();
        drop(ro_client);
        drop(ro_map);
    }
}
