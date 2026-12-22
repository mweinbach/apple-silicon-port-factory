use std::ffi::c_void;
use std::sync::Arc;

use d3d12_metal::layout::PlacedFootprint;
use d3d12_metal::metal::cmdlist::{
    CommandAllocator as MtlCommandAllocator, CommandList as MtlCommandList, CopyLoc,
};
use d3d12_metal::metal::queue::{ListType, Queue as MtlQueue};
use d3d12_metal::metal::resource::Resource as MtlResource;
use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};

use super::abi::{
    TileCoord, TileRegionSize, D3D12_TILE_SIZE_BYTES, E_INVALIDARG, E_NOTIMPL, E_PENDING, S_OK,
};
use super::gdeflate::{
    GDEFLATE_HEADER_SIZE, GDEFLATE_ID, GDEFLATE_MAGIC, GDEFLATE_TILE_SIZE_IDX_64K,
};
use super::queue::standard_tile_shape;
use super::*;
use crate::com::Guid;
use crate::d3d12::com::Obj;
use crate::types::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};

unsafe fn vtbl_entry(obj: usize, slot: usize) -> usize {
    let vt = std::ptr::read_unaligned(obj as *const *const usize);
    std::ptr::read_unaligned(vt.add(slot))
}

unsafe fn com_qi(obj: usize, riid: &Guid, out: &mut usize) -> i32 {
    let f: unsafe extern "win64" fn(usize, usize, *mut usize) -> i32 =
        std::mem::transmute(vtbl_entry(obj, 0));
    f(obj, riid as *const Guid as usize, out as *mut usize)
}

unsafe fn com_release(obj: usize) -> u32 {
    let f: unsafe extern "win64" fn(usize) -> u32 = std::mem::transmute(vtbl_entry(obj, 2));
    f(obj)
}

unsafe fn custom_decomp_get_event(q: usize) -> HANDLE {
    let f: unsafe extern "win64" fn(usize) -> HANDLE = std::mem::transmute(vtbl_entry(q, 3));
    f(q)
}

unsafe fn custom_decomp_get_requests(
    q: usize,
    max_requests: u32,
    requests: *mut DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST,
    num_requests: &mut u32,
) -> i32 {
    let f: unsafe extern "win64" fn(
        usize,
        u32,
        *mut DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST,
        *mut u32,
    ) -> i32 = std::mem::transmute(vtbl_entry(q, 4));
    f(q, max_requests, requests, num_requests as *mut u32)
}

unsafe fn custom_decomp_set_results(
    q: usize,
    results: &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT],
) -> i32 {
    let f: unsafe extern "win64" fn(
        usize,
        u32,
        *const DSTORAGE_CUSTOM_DECOMPRESSION_RESULT,
    ) -> i32 = std::mem::transmute(vtbl_entry(q, 5));
    f(q, results.len() as u32, results.as_ptr())
}

unsafe fn custom_decomp_get_requests1(
    q: usize,
    flags: u32,
    max_requests: u32,
    requests: *mut DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST,
    num_requests: &mut u32,
) -> i32 {
    let f: unsafe extern "win64" fn(
        usize,
        u32,
        u32,
        *mut DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST,
        *mut u32,
    ) -> i32 = std::mem::transmute(vtbl_entry(q, 6));
    f(q, flags, max_requests, requests, num_requests as *mut u32)
}

unsafe fn factory_create_queue(
    factory: usize,
    desc: &DSTORAGE_QUEUE_DESC,
    riid: usize,
    out: &mut usize,
) -> i32 {
    let f: unsafe extern "win64" fn(usize, *const DSTORAGE_QUEUE_DESC, usize, *mut usize) -> i32 =
        std::mem::transmute(vtbl_entry(factory, 3));
    f(factory, desc as *const DSTORAGE_QUEUE_DESC, riid, out as *mut usize)
}

unsafe fn factory_open_file(
    factory: usize,
    path: &str,
    riid: usize,
    out: &mut usize,
) -> i32 {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let f: unsafe extern "win64" fn(usize, *const u16, usize, *mut usize) -> i32 =
        std::mem::transmute(vtbl_entry(factory, 4));
    f(factory, wide.as_ptr(), riid, out as *mut usize)
}

unsafe fn factory_create_status_array(
    factory: usize,
    capacity: u32,
    riid: usize,
    out: &mut usize,
) -> i32 {
    let f: unsafe extern "win64" fn(usize, u32, *const u8, usize, *mut usize) -> i32 =
        std::mem::transmute(vtbl_entry(factory, 5));
    f(factory, capacity, std::ptr::null(), riid, out as *mut usize)
}

unsafe fn file_get_info(file: usize, out: &mut [u8; 52]) -> i32 {
    let f: unsafe extern "win64" fn(usize, *mut u8) -> i32 =
        std::mem::transmute(vtbl_entry(file, 4));
    f(file, out.as_mut_ptr())
}

unsafe fn status_is_complete(sa: usize, index: u32) -> bool {
    let f: unsafe extern "win64" fn(usize, u32) -> u8 =
        std::mem::transmute(vtbl_entry(sa, 3));
    f(sa, index) != 0
}

unsafe fn status_get_hresult(sa: usize, index: u32) -> i32 {
    let f: unsafe extern "win64" fn(usize, u32) -> i32 =
        std::mem::transmute(vtbl_entry(sa, 4));
    f(sa, index)
}

unsafe fn wait_status_complete(sa: usize, index: u32, timeout_ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while !status_is_complete(sa, index) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for DirectStorage status[{index}] to complete"
        );
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
}

unsafe fn queue_enqueue_request(q: usize, req: &DSTORAGE_REQUEST) {
    let f: unsafe extern "win64" fn(usize, usize) = std::mem::transmute(vtbl_entry(q, 3));
    f(q, req as *const DSTORAGE_REQUEST as usize);
}

unsafe fn queue_enqueue_status(q: usize, sa: usize, index: u32) {
    let f: unsafe extern "win64" fn(usize, usize, u32) =
        std::mem::transmute(vtbl_entry(q, 4));
    f(q, sa, index);
}

unsafe fn queue_enqueue_signal(q: usize, fence: usize, value: u64) {
    let f: unsafe extern "win64" fn(usize, usize, u64) =
        std::mem::transmute(vtbl_entry(q, 5));
    f(q, fence, value);
}

unsafe fn queue_submit(q: usize) {
    let f: unsafe extern "win64" fn(usize) = std::mem::transmute(vtbl_entry(q, 6));
    f(q);
}

unsafe fn queue_cancel(q: usize, mask: u64, value: u64) {
    let f: unsafe extern "win64" fn(usize, u64, u64) = std::mem::transmute(vtbl_entry(q, 7));
    f(q, mask, value);
}

unsafe fn queue_close(q: usize) {
    let f: unsafe extern "win64" fn(usize) = std::mem::transmute(vtbl_entry(q, 8));
    f(q);
}

unsafe fn queue_get_error_event(q: usize) -> HANDLE {
    let f: unsafe extern "win64" fn(usize) -> HANDLE = std::mem::transmute(vtbl_entry(q, 9));
    f(q)
}

unsafe fn queue_retrieve_error_record(q: usize) -> DSTORAGE_ERROR_RECORD {
    let mut rec: DSTORAGE_ERROR_RECORD = std::mem::zeroed();
    let f: unsafe extern "win64" fn(usize, *mut DSTORAGE_ERROR_RECORD) =
        std::mem::transmute(vtbl_entry(q, 10));
    f(q, &mut rec as *mut DSTORAGE_ERROR_RECORD);
    rec
}

unsafe fn queue_query(q: usize) -> DSTORAGE_QUEUE_INFO {
    let mut info: DSTORAGE_QUEUE_INFO = std::mem::zeroed();
    let f: unsafe extern "win64" fn(usize, *mut DSTORAGE_QUEUE_INFO) =
        std::mem::transmute(vtbl_entry(q, 11));
    f(q, &mut info as *mut DSTORAGE_QUEUE_INFO);
    info
}

unsafe fn queue_enqueue_set_event(q: usize, handle: HANDLE) {
    let f: unsafe extern "win64" fn(usize, HANDLE) = std::mem::transmute(vtbl_entry(q, 12));
    f(q, handle);
}

unsafe fn queue_get_compression_support(q: usize, fmt: u8) -> u32 {
    let f: extern "win64" fn(usize, u8) -> u32 = std::mem::transmute(vtbl_entry(q, 13));
    f(q, fmt)
}

fn make_mem_to_mem_request(
    compression: u8,
    src: &[u8],
    dst: &mut [u8],
    uncompressed_size: u32,
    tag: u64,
    name: Option<&[u8]>,
) -> DSTORAGE_REQUEST {
    let mut req = DSTORAGE_REQUEST {
        options: DSTORAGE_REQUEST_OPTIONS::new(
            compression,
            DSTORAGE_REQUEST_SOURCE_MEMORY,
            DSTORAGE_REQUEST_DESTINATION_MEMORY,
        ),
        source: [0u8; 24],
        destination: [0u8; 40],
        uncompressed_size,
        _pad0: 0,
        cancellation_tag: tag,
        name: name.map_or(std::ptr::null(), |s| s.as_ptr()),
    };
    req.source[0..8].copy_from_slice(&(src.as_ptr() as u64).to_le_bytes());
    req.source[8..12].copy_from_slice(&(src.len() as u32).to_le_bytes());
    req.destination[0..8].copy_from_slice(&(dst.as_mut_ptr() as u64).to_le_bytes());
    req.destination[8..12].copy_from_slice(&(dst.len() as u32).to_le_bytes());
    req
}

fn make_file_to_mem_request(
    compression: u8,
    file: usize,
    offset: u64,
    src_size: u32,
    dst: &mut [u8],
    uncompressed_size: u32,
    tag: u64,
) -> DSTORAGE_REQUEST {
    let mut req = DSTORAGE_REQUEST {
        options: DSTORAGE_REQUEST_OPTIONS::new(
            compression,
            DSTORAGE_REQUEST_SOURCE_FILE,
            DSTORAGE_REQUEST_DESTINATION_MEMORY,
        ),
        source: [0u8; 24],
        destination: [0u8; 40],
        uncompressed_size,
        _pad0: 0,
        cancellation_tag: tag,
        name: std::ptr::null(),
    };
    req.source[0..8].copy_from_slice(&(file as u64).to_le_bytes());
    req.source[8..16].copy_from_slice(&offset.to_le_bytes());
    req.source[16..20].copy_from_slice(&src_size.to_le_bytes());
    req.destination[0..8].copy_from_slice(&(dst.as_mut_ptr() as u64).to_le_bytes());
    req.destination[8..12].copy_from_slice(&(dst.len() as u32).to_le_bytes());
    req
}

fn make_mixed_test_data(len: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(len);
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in 0..len {
        // Mix compressible runs and pseudorandom blocks across 64 KiB tile boundaries.
        if (i / 4096) % 3 == 0 {
            data.push((i % 29) as u8);
        } else {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            data.push((x & 0xFF) as u8);
        }
    }
    data
}

#[test]
fn dstorage_factory_and_queue_work() {
    let mut factory = 0usize;
    assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
    assert_ne!(factory, 0);

    let mut codec = 0usize;
    assert_eq!(
        DStorageCreateCompressionCodec(DSTORAGE_COMPRESSION_FORMAT_GDEFLATE, 4, 0, &mut codec),
        S_OK
    );
    assert_ne!(codec, 0);

    // DirectStorage 1.2 only defines GDeflate (1) as a built-in codec:
    // NONE (0) -> E_INVALIDARG, reserved (2..=0x7F) & custom (>= 0x80) -> E_NOTIMPL.
    let mut bad_codec = 0usize;
    assert_eq!(
        DStorageCreateCompressionCodec(DSTORAGE_COMPRESSION_FORMAT_NONE, 1, 0, &mut bad_codec),
        E_INVALIDARG
    );
    assert_eq!(bad_codec, 0);
    assert_eq!(
        DStorageCreateCompressionCodec(2, 1, 0, &mut bad_codec),
        E_NOTIMPL
    );
    assert_eq!(bad_codec, 0);
    assert_eq!(
        DStorageCreateCompressionCodec(DSTORAGE_CUSTOM_COMPRESSION_0, 1, 0, &mut bad_codec),
        E_NOTIMPL
    );
    assert_eq!(bad_codec, 0);

    // Factory SetDebugFlags (slot 6) and SetStagingBufferSize (slot 7) ordering check.
    unsafe {
        let set_dbg: unsafe extern "win64" fn(usize, u32) =
            std::mem::transmute(vtbl_entry(factory, 6));
        let set_staging: unsafe extern "win64" fn(usize, u32) -> i32 =
            std::mem::transmute(vtbl_entry(factory, 7));
        set_dbg(factory, 0);
        assert_eq!(set_staging(factory, 16 * 1024 * 1024), S_OK);

        // Queue GetCompressionSupport must report CPU_FALLBACK for GDeflate and NONE for custom.
        let desc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: std::ptr::null(),
            device: 0,
        };
        let mut queue = 0usize;
        assert_eq!(
            factory_create_queue(
                factory,
                &desc,
                &IID_IDSTORAGE_QUEUE2 as *const Guid as usize,
                &mut queue
            ),
            S_OK
        );
        assert_eq!(
            queue_get_compression_support(queue, DSTORAGE_COMPRESSION_FORMAT_GDEFLATE),
            DSTORAGE_COMPRESSION_SUPPORT_CPU_FALLBACK
        );
        assert_eq!(
            queue_get_compression_support(queue, DSTORAGE_COMPRESSION_FORMAT_NONE),
            DSTORAGE_COMPRESSION_SUPPORT_NONE
        );
        assert_eq!(
            queue_get_compression_support(queue, DSTORAGE_CUSTOM_COMPRESSION_0),
            DSTORAGE_COMPRESSION_SUPPORT_NONE
        );
        com_release(queue);
        com_release(codec);
        com_release(factory);
    }
}

#[test]
fn gdeflate_multi_tile_round_trip_and_codec_vtable() {
    let mut codec = 0usize;
    assert_eq!(
        DStorageCreateCompressionCodec(
            DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            4,
            &IID_IDSTORAGE_COMPRESSION_CODEC as *const Guid as usize,
            &mut codec
        ),
        S_OK
    );

    // Test 0 bytes, sub-tile, exact 1 tile (64 KiB), exact 2 tiles (128 KiB),
    // and multi-tile with non-zero remainder (> 3 tiles = 200,000 bytes).
    for &(len, setting) in &[
        (0usize, DSTORAGE_COMPRESSION_DEFAULT),
        (1234, DSTORAGE_COMPRESSION_FASTEST),
        (GDEFLATE_TILE_SIZE, DSTORAGE_COMPRESSION_DEFAULT),
        (GDEFLATE_TILE_SIZE * 2, DSTORAGE_COMPRESSION_BEST_RATIO),
        (200_000, DSTORAGE_COMPRESSION_DEFAULT),
    ] {
        let input = make_mixed_test_data(len);
        unsafe {
            let bound_fn: unsafe extern "win64" fn(usize, usize) -> usize =
                std::mem::transmute(vtbl_entry(codec, 5));
            let comp_fn: unsafe extern "win64" fn(
                usize,
                *const u8,
                usize,
                i32,
                *mut u8,
                usize,
                *mut usize,
            ) -> i32 = std::mem::transmute(vtbl_entry(codec, 3));
            let decomp_fn: unsafe extern "win64" fn(
                usize,
                *const u8,
                usize,
                *mut u8,
                usize,
                *mut usize,
            ) -> i32 = std::mem::transmute(vtbl_entry(codec, 4));

            let bound = bound_fn(codec, input.len());
            let mut compressed = vec![0u8; bound];
            let mut comp_size = 0usize;
            assert_eq!(
                comp_fn(
                    codec,
                    input.as_ptr(),
                    input.len(),
                    setting,
                    compressed.as_mut_ptr(),
                    compressed.len(),
                    &mut comp_size
                ),
                S_OK
            );
            assert!(comp_size >= GDEFLATE_HEADER_SIZE);
            assert!(comp_size <= bound);
            // Verify TileStreamHeader magic & tile metadata.
            assert_eq!(compressed[0], GDEFLATE_ID);
            assert_eq!(compressed[1], GDEFLATE_MAGIC);
            let expected_tiles = if len == 0 {
                0u16
            } else {
                len.div_ceil(GDEFLATE_TILE_SIZE) as u16
            };
            assert_eq!(u16::from_le_bytes([compressed[2], compressed[3]]), expected_tiles);
            let bitfield = u32::from_le_bytes([
                compressed[4],
                compressed[5],
                compressed[6],
                compressed[7],
            ]);
            assert_eq!(bitfield & 0x3, GDEFLATE_TILE_SIZE_IDX_64K);
            assert_eq!(bitfield >> 20, 0);

            let mut output = vec![0xAAu8; input.len()];
            let mut out_size = 0usize;
            assert_eq!(
                decomp_fn(
                    codec,
                    compressed.as_ptr(),
                    comp_size,
                    output.as_mut_ptr(),
                    output.len(),
                    &mut out_size
                ),
                S_OK
            );
            assert_eq!(out_size, input.len());
            assert_eq!(output, input, "GDeflate round-trip mismatch for len={len}");
        }
    }
    unsafe {
        com_release(codec);
    }
}

#[test]
fn gdeflate_corrupt_streams_fail_honestly_never_memcpy() {
    let original = make_mixed_test_data(150_000);
    let valid = compress_gdeflate(&original, DSTORAGE_COMPRESSION_DEFAULT).unwrap();

    // 1. Plain uncompressed/random garbage (not a GDeflate stream) must fail and NOT memcpy.
    let garbage = b"NOT_GDEFLATE_RAW_BYTES_MUST_NOT_BE_MEMCPIED_INTO_OUTPUT";
    let mut dst = vec![0x5Au8; garbage.len() + 64];
    let err = decompress_gdeflate(garbage, &mut dst).unwrap_err();
    assert_eq!(err, E_DSTORAGE_DECOMPRESSION_ERROR);
    assert!(dst.iter().all(|&b| b == 0x5A), "corrupt decode must not overwrite dst");

    // 2. Bad magic byte.
    let mut bad_magic = valid.clone();
    bad_magic[1] ^= 0x01;
    let mut out = vec![0x5Au8; original.len()];
    assert_eq!(
        decompress_gdeflate(&bad_magic, &mut out),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );
    assert!(out.iter().all(|&b| b == 0x5A));

    // 3. Non-zero reserved bits in header.
    let mut bad_reserved = valid.clone();
    bad_reserved[7] = 0x80;
    assert_eq!(
        decompress_gdeflate(&bad_reserved, &mut out),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // 4. Truncated stream.
    assert_eq!(
        decompress_gdeflate(&valid[..valid.len() / 2], &mut out),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // 5. Corrupted block header / payload in tile 2 (last tile) must fail atomically
    //    (tiles 0 and 1 succeed, tile 2 fails -> dst must remain untouched).
    let mut bad_payload = valid.clone();
    let num_tiles = u16::from_le_bytes([bad_payload[2], bad_payload[3]]) as usize;
    assert_eq!(num_tiles, 3);
    let tile2_rel = u32::from_le_bytes([
        bad_payload[GDEFLATE_HEADER_SIZE + 8],
        bad_payload[GDEFLATE_HEADER_SIZE + 9],
        bad_payload[GDEFLATE_HEADER_SIZE + 10],
        bad_payload[GDEFLATE_HEADER_SIZE + 11],
    ]) as usize;
    let tile2_start = GDEFLATE_HEADER_SIZE + num_tiles * 4 + tile2_rel;
    // Set BTYPE = 3 (reserved/illegal) in tile 2's first byte (bits 1..=2).
    bad_payload[tile2_start] |= 0x06;
    let mut out2 = vec![0x5Au8; original.len()];
    assert_eq!(
        decompress_gdeflate(&bad_payload, &mut out2),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );
    assert!(
        out2.iter().all(|&b| b == 0x5A),
        "atomic decompression must leave dst untouched on tile error"
    );

    // 6. Undersized destination buffer must fail honestly.
    let mut too_small = vec![0x5Au8; original.len() - 1];
    assert_eq!(
        decompress_gdeflate(&valid, &mut too_small),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );
    assert!(too_small.iter().all(|&b| b == 0x5A));
}

#[test]
fn queue_memory_file_sync_cancel_and_error_records() {
    let mut factory = 0usize;
    assert_eq!(
        DStorageGetFactory(&IID_IDSTORAGE_FACTORY as *const Guid as usize, &mut factory),
        S_OK
    );

    // Create a memory-source queue and a file-source queue.
    let mem_desc = DSTORAGE_QUEUE_DESC {
        source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
        capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
        priority: 0,
        _pad0: [0; 5],
        name: b"test-mem-queue\0".as_ptr(),
        device: 0,
    };
    let file_desc = DSTORAGE_QUEUE_DESC {
        source_type: DSTORAGE_REQUEST_SOURCE_FILE as u64,
        capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
        priority: 0,
        _pad0: [0; 5],
        name: b"test-file-queue\0".as_ptr(),
        device: 0,
    };

    let mut mem_q = 0usize;
    let mut file_q = 0usize;
    let mut status = 0usize;
    unsafe {
        assert_eq!(
            factory_create_queue(
                factory,
                &mem_desc,
                &IID_IDSTORAGE_QUEUE2 as *const Guid as usize,
                &mut mem_q
            ),
            S_OK
        );
        assert_eq!(
            factory_create_queue(
                factory,
                &file_desc,
                &IID_IDSTORAGE_QUEUE2 as *const Guid as usize,
                &mut file_q
            ),
            S_OK
        );
        assert_eq!(
            factory_create_status_array(
                factory,
                4,
                &IID_IDSTORAGE_STATUS_ARRAY as *const Guid as usize,
                &mut status
            ),
            S_OK
        );

        // Prepare payloads (uncompressed + multi-tile > 64 KiB GDeflate).
        let raw_src = b"DirectStorage uncompressed memory payload 0123456789".to_vec();
        let mut raw_dst = vec![0u8; raw_src.len()];

        let big_plain = make_mixed_test_data(140_000);
        let big_comp = compress_gdeflate(&big_plain, DSTORAGE_COMPRESSION_DEFAULT).unwrap();
        let mut big_dst = vec![0u8; big_plain.len()];

        let cancel_src = b"SHOULD_BE_CANCELLED_BEFORE_SUBMIT".to_vec();
        let mut cancel_dst = vec![0xCCu8; cancel_src.len()];

        let req_raw = make_mem_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &raw_src,
            &mut raw_dst,
            raw_src.len() as u32,
            0x0001_0001,
            Some(b"raw_mem\0"),
        );
        let req_gdeflate = make_mem_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            &big_comp,
            &mut big_dst,
            big_plain.len() as u32,
            0x0001_0002,
            Some(b"gdeflate_mem\0"),
        );
        let req_cancel = make_mem_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &cancel_src,
            &mut cancel_dst,
            cancel_src.len() as u32,
            0xDEAD_0042,
            Some(b"cancelled_req\0"),
        );

        let ev = crate::kernel32::threads::CreateEventA(
            std::ptr::null_mut(),
            1,
            0,
            std::ptr::null(),
        );
        assert!(!ev.is_null());

        // Enqueue all requests + status + set_event BEFORE Submit().
        queue_enqueue_request(mem_q, &req_raw);
        queue_enqueue_request(mem_q, &req_gdeflate);
        queue_enqueue_request(mem_q, &req_cancel);
        queue_enqueue_status(mem_q, status, 0);
        queue_enqueue_set_event(mem_q, ev);

        // Verify real Queue::Query counts before Submit().
        let info_before = queue_query(mem_q);
        assert_eq!(info_before.desc.capacity, DSTORAGE_MIN_QUEUE_CAPACITY);
        assert_eq!(info_before.empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY - 5);
        assert_eq!(info_before.request_count_until_auto_submit, 64 - 5);

        // Status[0] must be pending and event unsignaled before Submit().
        assert!(!status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), E_PENDING);
        assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

        // Cancel req_cancel by tag mask before Submit().
        queue_cancel(mem_q, 0xFFFF_0000, 0xDEAD_0000);
        let info_after_cancel = queue_query(mem_q);
        assert_eq!(
            info_after_cancel.empty_slot_count,
            DSTORAGE_MIN_QUEUE_CAPACITY - 4
        );

        // Submit and wait on async completion event.
        queue_submit(mem_q);
        assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 5000), WAIT_OBJECT_0);

        let info_after_submit = queue_query(mem_q);
        assert_eq!(info_after_submit.empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY);
        assert_eq!(raw_dst, raw_src);
        assert_eq!(big_dst, big_plain);
        assert!(
            cancel_dst.iter().all(|&b| b == 0xCC),
            "cancelled request must not modify destination"
        );
        assert!(status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), S_OK);
        let clean_err = queue_retrieve_error_record(mem_q);
        assert_eq!(clean_err.failure_count, 0);
        assert_eq!(clean_err.first_failure.command_type, DSTORAGE_COMMAND_TYPE_NONE);
        crate::kernel32::threads::CloseHandle(ev);

        // ---- File-to-Memory uncompressed + GDeflate ----
        let tmp_path = std::env::temp_dir().join(format!(
            "dstorage_test_{}_{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut file_blob = Vec::new();
        let raw_offset = 0u64;
        file_blob.extend_from_slice(&raw_src);
        let gdef_offset = file_blob.len() as u64;
        file_blob.extend_from_slice(&big_comp);
        std::fs::write(&tmp_path, &file_blob).unwrap();

        // Nonexistent file must fail honestly.
        let mut missing_file = 0usize;
        assert!(
            factory_open_file(
                factory,
                "/nonexistent/path/definitely_missing_dstorage_file.bin",
                &IID_IDSTORAGE_FILE as *const Guid as usize,
                &mut missing_file
            ) < 0
        );
        assert_eq!(missing_file, 0);

        let mut ds_file = 0usize;
        let tmp_str = tmp_path.to_string_lossy().into_owned();
        assert_eq!(
            factory_open_file(
                factory,
                &tmp_str,
                &IID_IDSTORAGE_FILE as *const Guid as usize,
                &mut ds_file
            ),
            S_OK
        );
        let mut file_info = [0u8; 52];
        assert_eq!(file_get_info(ds_file, &mut file_info), S_OK);
        let size_hi = u32::from_le_bytes(file_info[32..36].try_into().unwrap()) as u64;
        let size_lo = u32::from_le_bytes(file_info[36..40].try_into().unwrap()) as u64;
        assert_eq!((size_hi << 32) | size_lo, file_blob.len() as u64);

        let mut file_raw_dst = vec![0u8; raw_src.len()];
        let mut file_gdef_dst = vec![0u8; big_plain.len()];
        let freq1 = make_file_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            ds_file,
            raw_offset,
            raw_src.len() as u32,
            &mut file_raw_dst,
            raw_src.len() as u32,
            1,
        );
        let freq2 = make_file_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            ds_file,
            gdef_offset,
            big_comp.len() as u32,
            &mut file_gdef_dst,
            big_plain.len() as u32,
            2,
        );
        queue_enqueue_request(file_q, &freq1);
        queue_enqueue_request(file_q, &freq2);
        queue_enqueue_status(file_q, status, 1);
        queue_submit(file_q);
        wait_status_complete(status, 1, 5000);

        assert!(status_is_complete(status, 1));
        assert_eq!(status_get_hresult(status, 1), S_OK);
        assert_eq!(file_raw_dst, raw_src);
        assert_eq!(file_gdef_dst, big_plain);

        // ---- Error record + GetErrorEvent + invalid Tiles + unknown built-in format ----
        let err_ev = queue_get_error_event(mem_q);
        assert!(!err_ev.is_null());
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(err_ev, 0),
            WAIT_TIMEOUT
        );

        let corrupt_src = b"CORRUPT_GDEFLATE_STREAM_PAYLOAD".to_vec();
        let mut corrupt_dst = vec![0x77u8; 64];
        let req_corrupt = make_mem_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            &corrupt_src,
            &mut corrupt_dst,
            64,
            0x1111,
            Some(b"bad_gdef\0"),
        );
        // Null resource in TILES destination must fail honestly with E_INVALIDARG.
        let mut tiles_req = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_NONE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_TILES,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: 4,
            _pad0: 0,
            cancellation_tag: 0x2222,
            name: b"tiles_null_res\0".as_ptr(),
        };
        tiles_req.source[0..8].copy_from_slice(&(raw_src.as_ptr() as u64).to_le_bytes());
        tiles_req.source[8..12].copy_from_slice(&4u32.to_le_bytes());

        // Reserved unknown built-in compression format (0x02 < 0x80) must fail with E_INVALIDARG.
        let mut unknown_fmt_dst = vec![0u8; 16];
        let req_unknown_fmt = make_mem_to_mem_request(
            0x02,
            &raw_src[..16],
            &mut unknown_fmt_dst,
            16,
            0x3333,
            Some(b"unknown_fmt\0"),
        );

        queue_enqueue_request(mem_q, &req_corrupt);
        queue_enqueue_request(mem_q, &tiles_req);
        queue_enqueue_status(mem_q, status, 2);
        queue_enqueue_request(mem_q, &req_unknown_fmt);
        queue_enqueue_status(mem_q, status, 3);
        queue_submit(mem_q);
        wait_status_complete(status, 3, 5000);

        // Corrupt GDeflate must not overwrite dst.
        assert!(corrupt_dst.iter().all(|&b| b == 0x77));
        // Status[2] reports first error of batch 1 (corrupt GDeflate), Status[3] reports E_INVALIDARG.
        assert!(status_is_complete(status, 2));
        assert_eq!(status_get_hresult(status, 2), E_DSTORAGE_DECOMPRESSION_ERROR);
        assert!(status_is_complete(status, 3));
        assert_eq!(status_get_hresult(status, 3), E_INVALIDARG);
        // Error event must now be signaled.
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(err_ev, 0),
            WAIT_OBJECT_0
        );
        let err_rec = queue_retrieve_error_record(mem_q);
        assert_eq!(err_rec.failure_count, 3);
        assert_eq!(err_rec.first_failure.hresult, E_DSTORAGE_DECOMPRESSION_ERROR);
        assert_eq!(err_rec.first_failure.command_type, DSTORAGE_COMMAND_TYPE_REQUEST);
        let req_name_bytes = &err_rec.first_failure.params.request.request_name;
        assert!(req_name_bytes.starts_with(b"bad_gdef\0"));
        // Retrieving the error record resets both failure_count and the error event.
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(err_ev, 0),
            WAIT_TIMEOUT
        );
        let err_rec2 = queue_retrieve_error_record(mem_q);
        assert_eq!(err_rec2.failure_count, 0);
        crate::kernel32::threads::CloseHandle(err_ev);

        // Close() drops pending requests without executing them.
        let mut closed_dst = vec![0x99u8; raw_src.len()];
        let req_after_close = make_mem_to_mem_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &raw_src,
            &mut closed_dst,
            raw_src.len() as u32,
            0x4444,
            None,
        );
        queue_enqueue_request(mem_q, &req_after_close);
        queue_close(mem_q);
        queue_submit(mem_q);
        assert!(closed_dst.iter().all(|&b| b == 0x99));

        com_release(ds_file);
        com_release(status);
        com_release(file_q);
        com_release(mem_q);
        com_release(factory);
        let _ = std::fs::remove_file(&tmp_path);
    }
}

#[test]
fn error_record_retrieval_preserves_the_next_notification() {
    check_error_notification_race(true);
}

#[test]
fn error_record_retrieval_clears_coalesced_notifications() {
    check_error_notification_race(false);
}

fn check_error_notification_race(pause_reader: bool) {
    use super::queue::schedule::{arm, Point};
    use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
    use std::time::Duration;

    unsafe {
        let mut factory = 0;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        let desc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: std::ptr::null(),
            device: 0,
        };
        let mut q = 0;
        let mut status = 0;
        assert_eq!(factory_create_queue(factory, &desc, 0, &mut q), S_OK);
        assert_eq!(
            factory_create_status_array(factory, 2, 0, &mut status),
            S_OK
        );
        let event = queue_get_error_event(q);
        assert!(!event.is_null());
        assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
        let mut dst = [[0xcc; 4]; 2];
        let _queue = crate::com::ComPtr::from_raw(q as *mut c_void).unwrap();
        let mut fail = |index: u32| {
            // A truncated GDeflate header fails on the worker. The tag identifies the request.
            let req = make_mem_to_mem_request(
                DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                b"fail",
                &mut dst[index as usize],
                4,
                u64::from(index) + 1,
                None,
            );
            queue_enqueue_request(q, &req);
            queue_enqueue_status(q, status, index);
            queue_submit(q);
        };
        let take = || {
            let record = queue_retrieve_error_record(q);
            assert_eq!(
                record.first_failure.command_type,
                DSTORAGE_COMMAND_TYPE_REQUEST
            );
            assert_eq!(record.first_failure.hresult, E_DSTORAGE_DECOMPRESSION_ERROR);
            (
                record.failure_count,
                record.first_failure.params.request.request.cancellation_tag,
            )
        };

        fail(0);
        assert_eq!(WaitForSingleObject(event, 5000), WAIT_OBJECT_0);
        wait_status_complete(status, 0, 5000);
        assert_eq!(
            status_get_hresult(status, 0),
            E_DSTORAGE_DECOMPRESSION_ERROR
        );
        assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);

        if pause_reader {
            // The first snapshot owns only failure 1. Publish failure 2 before
            // the reader returns, then require another notification and record.
            std::thread::scope(|scope| {
                let (taken, resume) = arm(q, Point::ErrorsTaken);
                let reader = scope.spawn(take);
                taken.recv_timeout(Duration::from_secs(5)).unwrap();
                fail(1);
                wait_status_complete(status, 1, 5000);
                resume.send(()).unwrap();
                assert_eq!(reader.join().unwrap(), (1, 1));
            });
            assert_eq!(
                WaitForSingleObject(event, 0),
                WAIT_OBJECT_0,
                "lost second failure"
            );
            assert_eq!(take(), (1, 2));
        } else {
            // The reader observes both failures before the worker continues.
            // No delayed signal may re-arm the event for an empty record.
            let (recorded, resume) = arm(q, Point::ErrorRecorded);
            fail(1);
            recorded.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(take(), (2, 1));
            resume.send(()).unwrap();
            wait_status_complete(status, 1, 5000);
        }

        assert_eq!(
            status_get_hresult(status, 1),
            E_DSTORAGE_DECOMPRESSION_ERROR
        );
        assert_eq!(
            WaitForSingleObject(event, 0),
            WAIT_TIMEOUT,
            "stale error notification"
        );
        assert_eq!(dst, [[0xcc; 4]; 2]);
        CloseHandle(event);
        com_release(status);
        com_release(factory);
    }
}

#[test]
fn dstorage_gpu_buffer_texture_and_fence_upload() {
    let Some(device) = d3d12_metal::metal::device() else {
        return;
    };
    unsafe {
        let mut factory = 0usize;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        let desc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: std::ptr::null(),
            device: 0,
        };
        let mut q = 0usize;
        assert_eq!(factory_create_queue(factory, &desc, 0, &mut q), S_OK);

        // Create a DEFAULT heap D3D12 buffer and 2-mip 2D texture + real ID3D12Fence.
        let hp = HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        };
        let buf_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: 4096,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let mut buf_res: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::d3d12::resource::create_committed(
                &hp,
                0,
                &buf_desc,
                0,
                std::ptr::null(),
                &crate::d3d12::vtables::IID_ID3D12Resource,
                &mut buf_res,
            ),
            S_OK
        );

        let tex_desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 2,
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            SampleCount: 1,
            ..Default::default()
        };
        let mut tex_res: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::d3d12::resource::create_committed(
                &hp,
                0,
                &tex_desc,
                0,
                std::ptr::null(),
                &crate::d3d12::vtables::IID_ID3D12Resource,
                &mut tex_res,
            ),
            S_OK
        );

        let mtl_fence = d3d12_metal::metal::fence::Fence::new(0).unwrap();
        let fence_obj = Obj::new(crate::d3d12::fence::Fence::standalone(mtl_fence, 0));

        // 1. GDeflate-compressed upload to D3D12 buffer at offset 256.
        let buf_plain = make_mixed_test_data(1024);
        let buf_comp = compress_gdeflate(&buf_plain, DSTORAGE_COMPRESSION_DEFAULT).unwrap();
        let mut req_buf = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_BUFFER,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: buf_plain.len() as u32,
            _pad0: 0,
            cancellation_tag: 1,
            name: std::ptr::null(),
        };
        req_buf.source[0..8].copy_from_slice(&(buf_comp.as_ptr() as u64).to_le_bytes());
        req_buf.source[8..12].copy_from_slice(&(buf_comp.len() as u32).to_le_bytes());
        req_buf.destination[0..8].copy_from_slice(&(buf_res as u64).to_le_bytes());
        req_buf.destination[8..16].copy_from_slice(&256u64.to_le_bytes());
        req_buf.destination[16..20].copy_from_slice(&(buf_plain.len() as u32).to_le_bytes());

        // 2. Texture region upload (4x4 sub-region of mip 0, tightly packed RGBA8 = 64 bytes).
        let region_pixels = vec![0xABu8; 4 * 4 * 4];
        let mut req_tex_reg = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_NONE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_TEXTURE_REGION,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: region_pixels.len() as u32,
            _pad0: 0,
            cancellation_tag: 2,
            name: std::ptr::null(),
        };
        req_tex_reg.source[0..8]
            .copy_from_slice(&(region_pixels.as_ptr() as u64).to_le_bytes());
        req_tex_reg.source[8..12]
            .copy_from_slice(&(region_pixels.len() as u32).to_le_bytes());
        req_tex_reg.destination[0..8].copy_from_slice(&(tex_res as u64).to_le_bytes());
        req_tex_reg.destination[8..12].copy_from_slice(&0u32.to_le_bytes()); // subresource 0
        req_tex_reg.destination[12..16].copy_from_slice(&2u32.to_le_bytes()); // left
        req_tex_reg.destination[16..20].copy_from_slice(&2u32.to_le_bytes()); // top
        req_tex_reg.destination[20..24].copy_from_slice(&0u32.to_le_bytes()); // front
        req_tex_reg.destination[24..28].copy_from_slice(&6u32.to_le_bytes()); // right
        req_tex_reg.destination[28..32].copy_from_slice(&6u32.to_le_bytes()); // bottom
        req_tex_reg.destination[32..36].copy_from_slice(&1u32.to_le_bytes()); // back

        // 3. Multiple subresources upload (mip 0: 8x8x4 = 256 bytes, mip 1: 4x4x4 = 64 bytes).
        let mips_pixels = vec![0xCDu8; 8 * 8 * 4 + 4 * 4 * 4];
        let mut req_mips = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_NONE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_MULTIPLE_SUBRESOURCES,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: mips_pixels.len() as u32,
            _pad0: 0,
            cancellation_tag: 3,
            name: std::ptr::null(),
        };
        req_mips.source[0..8].copy_from_slice(&(mips_pixels.as_ptr() as u64).to_le_bytes());
        req_mips.source[8..12].copy_from_slice(&(mips_pixels.len() as u32).to_le_bytes());
        req_mips.destination[0..8].copy_from_slice(&(tex_res as u64).to_le_bytes());
        req_mips.destination[8..12].copy_from_slice(&0u32.to_le_bytes()); // first_subresource

        // 4. Multiple subresources range upload (mip 1 only: 4x4x4 = 64 bytes).
        let mip1_pixels = vec![0xEFu8; 4 * 4 * 4];
        let mut req_mip_range = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_NONE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_MULTIPLE_SUBRESOURCES_RANGE,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: mip1_pixels.len() as u32,
            _pad0: 0,
            cancellation_tag: 4,
            name: std::ptr::null(),
        };
        req_mip_range.source[0..8]
            .copy_from_slice(&(mip1_pixels.as_ptr() as u64).to_le_bytes());
        req_mip_range.source[8..12]
            .copy_from_slice(&(mip1_pixels.len() as u32).to_le_bytes());
        req_mip_range.destination[0..8].copy_from_slice(&(tex_res as u64).to_le_bytes());
        req_mip_range.destination[8..12].copy_from_slice(&1u32.to_le_bytes()); // first_subresource
        req_mip_range.destination[12..16].copy_from_slice(&1u32.to_le_bytes()); // num_subresources

        // On a timeout, join the worker before releasing its source buffers.
        let queue = crate::com::ComPtr::from_raw(q as *mut c_void).unwrap();
        // Separate overlapping writes by a completed fence. DirectStorage allows
        // individual requests within a submission to finish in either order.
        queue_enqueue_request(q, &req_buf);
        queue_enqueue_request(q, &req_mips);
        queue_enqueue_signal(q, fence_obj as usize, 42);

        // Fence must not signal before Submit().
        assert_eq!(Obj::get(fence_obj).f.completed(), 0);

        queue_submit(q);
        assert!(Obj::get(fence_obj).f.wait_cpu(42, 5000));

        assert_eq!(Obj::get(fence_obj).f.completed(), 42);
        let err_rec = queue_retrieve_error_record(q);
        assert_eq!(err_rec.failure_count, 0);

        // Verify GPU buffer received exact decompressed bytes at offset 256.
        let res_ref = crate::d3d12::resource::from_ptr(buf_res).unwrap();
        let landed = res_ref.r.cpu_bytes(256, buf_plain.len()).unwrap();
        assert_eq!(landed, buf_plain);

        let tex = crate::d3d12::resource::from_ptr(tex_res).unwrap();
        assert_eq!(readback_tex2d_rgba8(&tex.r, 0), mips_pixels[..256]);
        assert_eq!(readback_tex2d_rgba8(&tex.r, 1), mips_pixels[256..]);

        queue_enqueue_request(q, &req_tex_reg);
        queue_enqueue_request(q, &req_mip_range);
        queue_enqueue_signal(q, fence_obj as usize, 43);
        assert_eq!(Obj::get(fence_obj).f.completed(), 42);
        queue_submit(q);
        assert!(Obj::get(fence_obj).f.wait_cpu(43, 5000));
        assert_eq!(queue_retrieve_error_record(q).failure_count, 0);

        // Read on a separate Metal copy queue after the native fence. Only the
        // center of mip 0 was replaced by the second submission.
        let pixels = readback_tex2d_rgba8(&tex.r, 0);
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let inside = (2..6).contains(&(i % 8)) && (2..6).contains(&(i / 8));
            assert_eq!(pixel, [if inside { 0xab } else { 0xcd }; 4], "pixel {i}");
        }
        assert_eq!(readback_tex2d_rgba8(&tex.r, 1), mip1_pixels);
        eprintln!(
            "DirectStorage fence and texture readback passed on {} (shader validation {})",
            device.name, device.shader_validation
        );

        Obj::release(fence_obj);
        crate::d3d12::com::com_release(tex_res);
        crate::d3d12::com::com_release(buf_res);
        drop(queue);
        com_release(factory);
    }
}

fn make_tiles_request(
    compression: u8,
    src: &[u8],
    res_ptr: *mut c_void,
    coord: TileCoord,
    region: TileRegionSize,
    uncompressed_size: u32,
    tag: u64,
    name: Option<&[u8]>,
) -> DSTORAGE_REQUEST {
    let mut req = DSTORAGE_REQUEST {
        options: DSTORAGE_REQUEST_OPTIONS::new(
            compression,
            DSTORAGE_REQUEST_SOURCE_MEMORY,
            DSTORAGE_REQUEST_DESTINATION_TILES,
        ),
        source: [0u8; 24],
        destination: [0u8; 40],
        uncompressed_size,
        _pad0: 0,
        cancellation_tag: tag,
        name: name.map_or(std::ptr::null(), |s| s.as_ptr()),
    };
    req.source[0..8].copy_from_slice(&(src.as_ptr() as u64).to_le_bytes());
    req.source[8..12].copy_from_slice(&(src.len() as u32).to_le_bytes());
    req.destination[0..8].copy_from_slice(&(res_ptr as u64).to_le_bytes());
    req.destination[8..12].copy_from_slice(&coord.x.to_le_bytes());
    req.destination[12..16].copy_from_slice(&coord.y.to_le_bytes());
    req.destination[16..20].copy_from_slice(&coord.z.to_le_bytes());
    req.destination[20..24].copy_from_slice(&coord.subresource.to_le_bytes());
    req.destination[24..28].copy_from_slice(&region.num_tiles.to_le_bytes());
    req.destination[28..32].copy_from_slice(&u32::from(region.use_box).to_le_bytes());
    req.destination[32..36].copy_from_slice(&region.width.to_le_bytes());
    req.destination[36..38].copy_from_slice(&region.height.to_le_bytes());
    req.destination[38..40].copy_from_slice(&region.depth.to_le_bytes());
    req
}

fn readback_tex2d_rgba8(tex: &Arc<MtlResource>, mip: u32) -> Vec<u8> {
    let w = (tex.desc.Width >> mip).max(1) as u32;
    let h = (tex.desc.Height >> mip).max(1);
    let row_bytes = (w as usize) * 4;
    let row_pitch = row_bytes.next_multiple_of(256).max(256);
    let total = (row_pitch * h as usize) as u64;
    let rb_desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: total,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        ..Default::default()
    };
    let rb_hp = HeapProperties {
        Type: heap_type::READBACK,
        ..Default::default()
    };
    let rb = Arc::new(MtlResource::new_committed_default(&rb_desc, &rb_hp, "dstorage rb").unwrap());
    rb.register_ptr();

    let queue = MtlQueue::new(ListType::Copy, "dstorage rb queue").unwrap();
    let alloc = MtlCommandAllocator::new(ListType::Copy).unwrap();
    let mut cl = MtlCommandList::new(ListType::Copy).unwrap();
    cl.begin(&alloc).unwrap();
    let fp = PlacedFootprint {
        offset: 0,
        format: 28,
        width: w,
        height: h,
        depth: 1,
        row_pitch: row_pitch as u32,
        _pad: 0,
    };
    cl.copy_texture_region(
        CopyLoc::Footprint(&rb, fp),
        [0, 0, 0],
        CopyLoc::Subresource(tex, mip),
        None,
    )
    .unwrap();
    cl.close().unwrap();
    let v = queue.submit(&[&cl.cb]);
    queue.timeline.wait_cpu(v, u64::MAX);

    let raw = rb.cpu_bytes(0, total as usize).unwrap();
    let mut tightly_packed = Vec::with_capacity(row_bytes * h as usize);
    for y in 0..h as usize {
        let off = y * row_pitch;
        tightly_packed.extend_from_slice(&raw[off..off + row_bytes]);
    }
    tightly_packed
}

#[test]
fn dstorage_tiles_gpu_upload_and_readback() {
    // Verify D3D12 standard 64 KiB tile geometry across common 2D, BC, and 3D formats.
    let desc2d = |fmt: u32| ResourceDesc {
        Dimension: dim::TEXTURE2D,
        Width: 512,
        Height: 512,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: fmt,
        SampleCount: 1,
        ..Default::default()
    };
    let desc3d = |fmt: u32| ResourceDesc {
        Dimension: dim::TEXTURE3D,
        Width: 64,
        Height: 64,
        DepthOrArraySize: 32,
        MipLevels: 1,
        Format: fmt,
        SampleCount: 1,
        ..Default::default()
    };
    assert_eq!(standard_tile_shape(&desc2d(61), 0), Some((256, 256, 1))); // R8_UNORM (8 bpp)
    assert_eq!(standard_tile_shape(&desc2d(54), 0), Some((256, 128, 1))); // R16_FLOAT (16 bpp)
    assert_eq!(standard_tile_shape(&desc2d(28), 0), Some((128, 128, 1))); // R8G8B8A8_UNORM (32 bpp)
    assert_eq!(standard_tile_shape(&desc2d(10), 0), Some((128, 64, 1)));  // R16G16B16A16_FLOAT (64 bpp)
    assert_eq!(standard_tile_shape(&desc2d(2), 0), Some((64, 64, 1)));    // R32G32B32A32_FLOAT (128 bpp)
    assert_eq!(standard_tile_shape(&desc2d(71), 0), Some((512, 256, 1))); // BC1_UNORM (8 B/4x4)
    assert_eq!(standard_tile_shape(&desc2d(98), 0), Some((256, 256, 1))); // BC7_UNORM (16 B/4x4)
    assert_eq!(standard_tile_shape(&desc3d(28), 0), Some((32, 32, 16)));  // 3D RGBA8
    assert_eq!(standard_tile_shape(&desc3d(2), 0), Some((16, 16, 16)));   // 3D RGBA32F

    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut factory = 0usize;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        let qdesc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: b"tiles-queue\0".as_ptr(),
            device: 0,
        };
        let mut q = 0usize;
        let mut status = 0usize;
        assert_eq!(factory_create_queue(factory, &qdesc, 0, &mut q), S_OK);
        assert_eq!(factory_create_status_array(factory, 4, 0, &mut status), S_OK);

        // 256x256 RGBA8 = 2x2 grid of 128x128 standard 64 KiB tiles.
        let hp = HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        };
        let tex256_desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            SampleCount: 1,
            ..Default::default()
        };
        let mut tex256_res: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::d3d12::resource::create_committed(
                &hp,
                0,
                &tex256_desc,
                0,
                std::ptr::null(),
                &crate::d3d12::vtables::IID_ID3D12Resource,
                &mut tex256_res,
            ),
            S_OK
        );

        // Fill each tile with a distinct RGBA pattern (128x128x4 = 65536 bytes per tile).
        let make_tile = |r: u8, g: u8, b: u8, a: u8| -> Vec<u8> {
            let mut v = vec![0u8; D3D12_TILE_SIZE_BYTES];
            for y in 0..128usize {
                for x in 0..128usize {
                    let off = (y * 128 + x) * 4;
                    v[off] = r.wrapping_add(x as u8);
                    v[off + 1] = g.wrapping_add(y as u8);
                    v[off + 2] = b;
                    v[off + 3] = a;
                }
            }
            v
        };
        let tile_00 = make_tile(0x10, 0x20, 0x30, 0xFF);
        let tile_10 = make_tile(0x40, 0x50, 0x60, 0xFF);
        let tile_01 = make_tile(0x70, 0x80, 0x90, 0xFF);
        let tile_11 = make_tile(0xA0, 0xB0, 0xC0, 0xFF);

        // 1. Upload tile (0,0) via UseBox=TRUE (1x1x1) compressed with GDeflate.
        let tile_00_comp = compress_gdeflate(&tile_00, DSTORAGE_COMPRESSION_FASTEST).unwrap();
        let req_00 = make_tiles_request(
            DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
            &tile_00_comp,
            tex256_res,
            TileCoord { x: 0, y: 0, z: 0, subresource: 0 },
            TileRegionSize { num_tiles: 1, use_box: true, width: 1, height: 1, depth: 1 },
            D3D12_TILE_SIZE_BYTES as u32,
            1,
            Some(b"tile_00\0"),
        );

        // 2. Upload tiles (1,0) and (0,1) via UseBox=FALSE linear wrap-around (NumTiles=2).
        let mut linear_pair = Vec::with_capacity(D3D12_TILE_SIZE_BYTES * 2);
        linear_pair.extend_from_slice(&tile_10);
        linear_pair.extend_from_slice(&tile_01);
        let req_lin = make_tiles_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &linear_pair,
            tex256_res,
            TileCoord { x: 1, y: 0, z: 0, subresource: 0 },
            TileRegionSize { num_tiles: 2, use_box: false, width: 0, height: 0, depth: 0 },
            (D3D12_TILE_SIZE_BYTES * 2) as u32,
            2,
            Some(b"tile_lin\0"),
        );

        // 3. Upload tile (1,1) via UseBox=TRUE (1x1x1) uncompressed.
        let req_11 = make_tiles_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &tile_11,
            tex256_res,
            TileCoord { x: 1, y: 1, z: 0, subresource: 0 },
            TileRegionSize { num_tiles: 1, use_box: true, width: 1, height: 1, depth: 1 },
            D3D12_TILE_SIZE_BYTES as u32,
            3,
            Some(b"tile_11\0"),
        );

        // 4. Partial edge tile upload on a 192x192 RGBA8 texture (tile (1,1) covers 64x64 pixels).
        let tex192_desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 192,
            Height: 192,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28,
            SampleCount: 1,
            ..Default::default()
        };
        let mut tex192_res: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::d3d12::resource::create_committed(
                &hp,
                0,
                &tex192_desc,
                0,
                std::ptr::null(),
                &crate::d3d12::vtables::IID_ID3D12Resource,
                &mut tex192_res,
            ),
            S_OK
        );
        let req_edge = make_tiles_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &tile_11,
            tex192_res,
            TileCoord { x: 1, y: 1, z: 0, subresource: 0 },
            TileRegionSize { num_tiles: 1, use_box: true, width: 1, height: 1, depth: 1 },
            D3D12_TILE_SIZE_BYTES as u32,
            4,
            Some(b"tile_edge\0"),
        );

        queue_enqueue_request(q, &req_00);
        queue_enqueue_request(q, &req_lin);
        queue_enqueue_request(q, &req_11);
        queue_enqueue_request(q, &req_edge);
        queue_enqueue_status(q, status, 0);
        queue_submit(q);
        wait_status_complete(status, 0, 5000);

        assert!(status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), S_OK);
        let err_rec = queue_retrieve_error_record(q);
        assert_eq!(err_rec.failure_count, 0);

        // Read back the 256x256 GPU texture and sample all four tile quadrants.
        let tex256_ref = crate::d3d12::resource::from_ptr(tex256_res).unwrap();
        let px256 = readback_tex2d_rgba8(&tex256_ref.r, 0);
        let check_px = |px: &[u8], w: usize, x: usize, y: usize, expected: [u8; 4]| {
            let off = (y * w + x) * 4;
            assert_eq!(&px[off..off + 4], &expected, "pixel mismatch at ({x}, {y})");
        };
        // Sample corners & interior of all 4 tiles:
        check_px(&px256, 256, 0, 0, [0x10, 0x20, 0x30, 0xFF]);
        check_px(&px256, 256, 127, 127, [0x10u8.wrapping_add(127), 0x20u8.wrapping_add(127), 0x30, 0xFF]);
        check_px(&px256, 256, 128, 0, [0x40, 0x50, 0x60, 0xFF]);
        check_px(&px256, 256, 255, 63, [0x40u8.wrapping_add(127), 0x50u8.wrapping_add(63), 0x60, 0xFF]);
        check_px(&px256, 256, 0, 128, [0x70, 0x80, 0x90, 0xFF]);
        check_px(&px256, 256, 64, 255, [0x70u8.wrapping_add(64), 0x80u8.wrapping_add(127), 0x90, 0xFF]);
        check_px(&px256, 256, 128, 128, [0xA0, 0xB0, 0xC0, 0xFF]);
        check_px(&px256, 256, 255, 255, [0xA0u8.wrapping_add(127), 0xB0u8.wrapping_add(127), 0xC0, 0xFF]);

        // Read back 192x192 texture and verify partial edge tile (1,1) landed at (128..192, 128..192).
        let tex192_ref = crate::d3d12::resource::from_ptr(tex192_res).unwrap();
        let px192 = readback_tex2d_rgba8(&tex192_ref.r, 0);
        check_px(&px192, 192, 128, 128, [0xA0, 0xB0, 0xC0, 0xFF]);
        check_px(&px192, 192, 191, 191, [0xA0u8.wrapping_add(63), 0xB0u8.wrapping_add(63), 0xC0, 0xFF]);

        // Out-of-bounds tile coordinate must fail honestly with E_INVALIDARG.
        let req_oob = make_tiles_request(
            DSTORAGE_COMPRESSION_FORMAT_NONE,
            &tile_00,
            tex256_res,
            TileCoord { x: 2, y: 0, z: 0, subresource: 0 },
            TileRegionSize { num_tiles: 1, use_box: true, width: 1, height: 1, depth: 1 },
            D3D12_TILE_SIZE_BYTES as u32,
            5,
            Some(b"tile_oob\0"),
        );
        queue_enqueue_request(q, &req_oob);
        queue_enqueue_status(q, status, 1);
        queue_submit(q);
        wait_status_complete(status, 1, 5000);
        assert!(status_is_complete(status, 1));
        assert_eq!(status_get_hresult(status, 1), E_INVALIDARG);
        let oob_rec = queue_retrieve_error_record(q);
        assert_eq!(oob_rec.failure_count, 1);
        assert_eq!(oob_rec.first_failure.hresult, E_INVALIDARG);

        crate::d3d12::com::com_release(tex192_res);
        crate::d3d12::com::com_release(tex256_res);
        com_release(status);
        com_release(q);
        com_release(factory);
    }
}

#[test]
fn custom_submit_between_dispatch_scan_and_front_selection() {
    use crate::kernel32::threads::{CloseHandle, CreateEventA, WaitForSingleObject};

    for auto_submit in [false, true] {
        unsafe {
            let mut factory = 0;
            assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
            let mut custom = 0;
            assert_eq!(
                com_qi(
                    factory,
                    &IID_IDSTORAGE_CUSTOM_DECOMPRESSION_QUEUE,
                    &mut custom
                ),
                S_OK
            );
            let ready = custom_decomp_get_event(custom);
            let done = CreateEventA(std::ptr::null_mut(), 1, 0, std::ptr::null());
            assert!(!ready.is_null() && !done.is_null());
            let desc = DSTORAGE_QUEUE_DESC {
                source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
                capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
                priority: 0,
                _pad0: [0; 5],
                name: std::ptr::null(),
                device: 0,
            };
            let mut q = 0;
            let mut status = 0;
            assert_eq!(factory_create_queue(factory, &desc, 0, &mut q), S_OK);
            assert_eq!(
                factory_create_status_array(factory, 2, 0, &mut status),
                S_OK
            );

            // One custom request, ordinary copies, status and event. In the auto case
            // enqueue exactly enough to submit when the final event is added.
            let entries = if auto_submit {
                queue_query(q).request_count_until_auto_submit
            } else {
                4
            };
            let mut first = [0xff; 4];
            let mut canceled = [0xcc; 4];
            let mut decoded = [0xdd; 4];
            let mut plain = vec![[0xee; 4]; usize::from(entries - 3)];
            // Join the worker before its raw destinations go out of scope, even on failure.
            let _queue = crate::com::ComPtr::from_raw(q as *mut c_void).unwrap();

            // Drain a first submission. Hold just this worker after it scans an empty
            // queue, with the lock released so Submit can install a new front.
            let (scanned, resume) = queue::schedule::arm(q, queue::schedule::Point::EmptyScan);
            let raw = DSTORAGE_COMPRESSION_FORMAT_NONE;
            queue_enqueue_request(
                q,
                &make_mem_to_mem_request(raw, b"head", &mut first, 4, 0, None),
            );
            queue_enqueue_status(q, status, 0);
            queue_submit(q);
            scanned
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            assert_eq!(status_get_hresult(status, 0), S_OK);
            assert_eq!(first, *b"head");

            let format = if auto_submit {
                u8::MAX
            } else {
                DSTORAGE_CUSTOM_COMPRESSION_0
            };
            queue_enqueue_request(
                q,
                &make_mem_to_mem_request(format, b"skip", &mut canceled, 4, 0xa1, None),
            );
            queue_enqueue_request(
                q,
                &make_mem_to_mem_request(format, b"xy", &mut decoded, 4, 0xb1, None),
            );
            queue_cancel(q, 0xf0, 0xa0);
            for dst in &mut plain {
                let req = make_mem_to_mem_request(raw, b"copy", dst, 4, 0xb2, None);
                queue_enqueue_request(q, &req);
            }
            queue_enqueue_status(q, status, 1);
            queue_enqueue_set_event(q, done);
            if !auto_submit {
                queue_submit(q);
            }
            assert_eq!(queue_query(q).empty_slot_count, desc.capacity - entries);
            resume.send(()).unwrap();

            assert_eq!(WaitForSingleObject(ready, 5000), WAIT_OBJECT_0);
            let mut jobs: [DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST; 2] = std::mem::zeroed();
            let mut count = 0;
            assert_eq!(
                custom_decomp_get_requests(custom, 2, jobs.as_mut_ptr(), &mut count),
                S_OK
            );
            assert_eq!(count, 1);
            assert_eq!(WaitForSingleObject(ready, 0), WAIT_TIMEOUT);
            assert_eq!(status_get_hresult(status, 1), E_PENDING);
            assert_eq!(WaitForSingleObject(done, 0), WAIT_TIMEOUT);
            assert_eq!(queue_query(q).empty_slot_count, desc.capacity - entries);

            let job = jobs[0];
            assert_eq!(job.compression_format, format);
            assert_eq!((job.src_size, job.dst_size), (2, 4));
            let src = std::slice::from_raw_parts(job.src_buffer.cast::<u8>(), 2);
            assert_eq!(src, b"xy");
            std::slice::from_raw_parts_mut(job.dst_buffer.cast::<u8>(), 4)
                .copy_from_slice(&[src[0], src[0], src[1], src[1]]);
            let result = DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                id: job.id,
                result: S_OK,
                _pad0: 0,
            };
            assert_eq!(custom_decomp_set_results(custom, &[result]), S_OK);
            assert_eq!(custom_decomp_set_results(custom, &[result]), E_INVALIDARG);
            assert_eq!(WaitForSingleObject(done, 5000), WAIT_OBJECT_0);
            assert_eq!(status_get_hresult(status, 1), S_OK);
            assert_eq!(decoded, *b"xxyy");
            assert!(plain.iter().all(|bytes| bytes == b"copy"));
            assert_eq!(canceled, [0xcc; 4]);
            assert_eq!(queue_query(q).empty_slot_count, desc.capacity);
            assert_eq!(queue_retrieve_error_record(q).failure_count, 0);

            com_release(status);
            CloseHandle(done);
            CloseHandle(ready);
            com_release(custom);
            com_release(factory);
        }
    }
}

#[test]
fn dstorage_custom_decompression_queue_async_roundtrip() {
    unsafe {
        let mut factory = 0usize;
        assert_eq!(
            DStorageGetFactory(&IID_IDSTORAGE_FACTORY as *const Guid as usize, &mut factory),
            S_OK
        );
        assert_ne!(factory, 0);

        // Obtain IDStorageCustomDecompressionQueue and Queue1 via Factory::QueryInterface
        // and directly via DStorageGetFactory.
        let mut custom_q = 0usize;
        let mut custom_q1 = 0usize;
        let mut custom_direct = 0usize;
        assert_eq!(
            com_qi(factory, &IID_IDSTORAGE_CUSTOM_DECOMPRESSION_QUEUE, &mut custom_q),
            S_OK
        );
        assert_eq!(
            com_qi(factory, &IID_IDSTORAGE_CUSTOM_DECOMPRESSION_QUEUE1, &mut custom_q1),
            S_OK
        );
        assert_eq!(
            DStorageGetFactory(
                &IID_IDSTORAGE_CUSTOM_DECOMPRESSION_QUEUE1 as *const Guid as usize,
                &mut custom_direct
            ),
            S_OK
        );
        assert_ne!(custom_q, 0);
        assert_eq!(custom_q, custom_q1);
        assert_eq!(custom_q, custom_direct);

        // Reverse QI from custom decompression queue back to IDStorageFactory.
        let mut factory_back = 0usize;
        assert_eq!(com_qi(custom_q, &IID_IDSTORAGE_FACTORY, &mut factory_back), S_OK);
        assert_eq!(factory_back, factory);
        com_release(factory_back);

        let custom_ev = custom_decomp_get_event(custom_q);
        assert!(!custom_ev.is_null());
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 0),
            WAIT_TIMEOUT
        );

        let qdesc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: b"custom-decomp-q\0".as_ptr(),
            device: 0,
        };
        let mut q = 0usize;
        let mut status = 0usize;
        assert_eq!(factory_create_queue(factory, &qdesc, 0, &mut q), S_OK);
        assert_eq!(factory_create_status_array(factory, 4, 0, &mut status), S_OK);

        // Custom compression codec (format 0x80: XOR 0x5A, format 0x81: XOR 0xA5).
        let plain1 = make_mixed_test_data(4096);
        let encoded1: Vec<u8> = plain1.iter().map(|&b| b ^ 0x5A).collect();
        let mut dst1 = vec![0xEEu8; plain1.len()];

        let plain2 = make_mixed_test_data(2048);
        let encoded2: Vec<u8> = plain2.iter().map(|&b| b ^ 0xA5).collect();
        let mut dst2 = vec![0xDDu8; plain2.len()];

        let has_metal = d3d12_metal::metal::device().is_some();
        let mut gpu_buf: *mut c_void = std::ptr::null_mut();
        let mut fence_obj: *mut Obj<crate::d3d12::fence::Fence> = std::ptr::null_mut();
        if has_metal {
            let hp = HeapProperties {
                Type: heap_type::DEFAULT,
                ..Default::default()
            };
            let bdesc = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 4096,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            assert_eq!(
                crate::d3d12::resource::create_committed(
                    &hp,
                    0,
                    &bdesc,
                    0,
                    std::ptr::null(),
                    &crate::d3d12::vtables::IID_ID3D12Resource,
                    &mut gpu_buf,
                ),
                S_OK
            );
            let mtl_fence = d3d12_metal::metal::fence::Fence::new(0).unwrap();
            fence_obj = Obj::new(crate::d3d12::fence::Fence::standalone(mtl_fence, 0));
        }

        let req1 = make_mem_to_mem_request(
            DSTORAGE_CUSTOM_COMPRESSION_0,
            &encoded1,
            &mut dst1,
            plain1.len() as u32,
            0xC001,
            Some(b"custom_mem\0"),
        );
        let req2 = if has_metal {
            let mut r = DSTORAGE_REQUEST {
                options: DSTORAGE_REQUEST_OPTIONS::new(
                    DSTORAGE_CUSTOM_COMPRESSION_0 + 1,
                    DSTORAGE_REQUEST_SOURCE_MEMORY,
                    DSTORAGE_REQUEST_DESTINATION_BUFFER,
                ),
                source: [0u8; 24],
                destination: [0u8; 40],
                uncompressed_size: plain2.len() as u32,
                _pad0: 0,
                cancellation_tag: 0xC002,
                name: b"custom_gpu_buf\0".as_ptr(),
            };
            r.source[0..8].copy_from_slice(&(encoded2.as_ptr() as u64).to_le_bytes());
            r.source[8..12].copy_from_slice(&(encoded2.len() as u32).to_le_bytes());
            r.destination[0..8].copy_from_slice(&(gpu_buf as u64).to_le_bytes());
            r.destination[8..16].copy_from_slice(&512u64.to_le_bytes());
            r.destination[16..20].copy_from_slice(&(plain2.len() as u32).to_le_bytes());
            r
        } else {
            make_mem_to_mem_request(
                DSTORAGE_CUSTOM_COMPRESSION_0 + 1,
                &encoded2,
                &mut dst2,
                plain2.len() as u32,
                0xC002,
                Some(b"custom_mem2\0"),
            )
        };

        let done_ev = crate::kernel32::threads::CreateEventA(
            std::ptr::null_mut(),
            1,
            0,
            std::ptr::null(),
        );
        assert!(!done_ev.is_null());

        queue_enqueue_request(q, &req1);
        queue_enqueue_request(q, &req2);
        queue_enqueue_status(q, status, 0);
        if has_metal {
            queue_enqueue_signal(q, fence_obj as usize, 100);
        }
        queue_enqueue_set_event(q, done_ev);

        // Submit() must return immediately and enqueue both custom requests onto the
        // custom decompression queue without signaling Status / Fence / Event yet.
        queue_submit(q);

        assert!(!status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), E_PENDING);
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(done_ev, 0),
            WAIT_TIMEOUT
        );
        if has_metal {
            assert_eq!(Obj::get(fence_obj).f.completed(), 0);
        }
        let info_pending = queue_query(q);
        assert!(info_pending.empty_slot_count < DSTORAGE_MIN_QUEUE_CAPACITY);

        // Custom decompression event MUST become signaled by the async queue worker.
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 5000),
            WAIT_OBJECT_0
        );

        // Spawn a real worker thread to process GetRequests / GetRequests1 + SetRequestResults.
        let worker_q = custom_q;
        let worker_ev = custom_ev as usize;
        let worker_status = status;
        let worker = std::thread::spawn(move || {
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(worker_ev as HANDLE, 5000),
                WAIT_OBJECT_0
            );

            // SELECT_BUILTIN must not pull custom requests or clear the event.
            let mut dummy: DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST = std::mem::zeroed();
            let mut builtin_cnt = 99u32;
            assert_eq!(
                custom_decomp_get_requests1(
                    worker_q,
                    DSTORAGE_GET_REQUEST_FLAG_SELECT_BUILTIN,
                    1,
                    &mut dummy,
                    &mut builtin_cnt
                ),
                S_OK
            );
            assert_eq!(builtin_cnt, 0);
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(worker_ev as HANDLE, 0),
                WAIT_OBJECT_0
            );

            // Fetch first request via IDStorageCustomDecompressionQueue::GetRequests.
            let mut r0: DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST = std::mem::zeroed();
            let mut n0 = 0u32;
            assert_eq!(custom_decomp_get_requests(worker_q, 1, &mut r0, &mut n0), S_OK);
            assert_eq!(n0, 1);
            assert_eq!(r0.compression_format, DSTORAGE_CUSTOM_COMPRESSION_0);
            // Second request is still pending, so the event must remain signaled.
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(worker_ev as HANDLE, 0),
                WAIT_OBJECT_0
            );

            // Fetch second request via IDStorageCustomDecompressionQueue1::GetRequests1(SELECT_ALL).
            let mut batch: [DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST; 4] = std::mem::zeroed();
            let mut n1 = 0u32;
            assert_eq!(
                custom_decomp_get_requests1(
                    worker_q,
                    DSTORAGE_GET_REQUEST_FLAG_SELECT_ALL,
                    4,
                    batch.as_mut_ptr(),
                    &mut n1
                ),
                S_OK
            );
            assert_eq!(n1, 1);
            let r1 = batch[0];
            assert_eq!(r1.compression_format, DSTORAGE_CUSTOM_COMPRESSION_0 + 1);
            // Queue is now drained, so event must be reset.
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(worker_ev as HANDLE, 0),
                WAIT_TIMEOUT
            );

            // Decompress r1 (second request) FIRST to verify FIFO barrier waits for r0.
            let src1 = std::slice::from_raw_parts(r1.src_buffer as *const u8, r1.src_size as usize);
            let out1 = std::slice::from_raw_parts_mut(r1.dst_buffer as *mut u8, r1.dst_size as usize);
            for (d, &s) in out1.iter_mut().zip(src1.iter()) {
                *d = s ^ 0xA5;
            }
            assert_eq!(
                custom_decomp_set_results(
                    worker_q,
                    &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                        id: r1.id,
                        result: S_OK,
                        _pad0: 0,
                    }]
                ),
                S_OK
            );
            // r0 is still pending so status[0] must NOT complete yet!
            assert!(!status_is_complete(worker_status, 0));

            // Now decompress r0 and submit its result.
            let src0 = std::slice::from_raw_parts(r0.src_buffer as *const u8, r0.src_size as usize);
            let out0 = std::slice::from_raw_parts_mut(r0.dst_buffer as *mut u8, r0.dst_size as usize);
            for (d, &s) in out0.iter_mut().zip(src0.iter()) {
                *d = s ^ 0x5A;
            }
            assert_eq!(
                custom_decomp_set_results(
                    worker_q,
                    &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                        id: r0.id,
                        result: S_OK,
                        _pad0: 0,
                    }]
                ),
                S_OK
            );
        });

        // Wait for the queue's SetEvent completion signal.
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(done_ev, 5000),
            WAIT_OBJECT_0
        );
        worker.join().unwrap();

        assert!(status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), S_OK);
        assert_eq!(dst1, plain1);
        if has_metal {
            assert_eq!(Obj::get(fence_obj).f.completed(), 100);
            let res_ref = crate::d3d12::resource::from_ptr(gpu_buf).unwrap();
            let landed = res_ref.r.cpu_bytes(512, plain2.len()).unwrap();
            assert_eq!(landed, plain2);
        } else {
            assert_eq!(dst2, plain2);
        }
        assert_eq!(queue_query(q).empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY);
        assert_eq!(queue_retrieve_error_record(q).failure_count, 0);

        // ---- Failure propagation path via SetRequestResults(err_hr) ----
        let err_ev = queue_get_error_event(q);
        let fail_ev = crate::kernel32::threads::CreateEventA(
            std::ptr::null_mut(),
            1,
            0,
            std::ptr::null(),
        );
        let mut fail_dst = vec![0x99u8; 64];
        let req_fail = make_mem_to_mem_request(
            DSTORAGE_CUSTOM_COMPRESSION_0 + 2,
            &encoded1[..64],
            &mut fail_dst,
            64,
            0xC003,
            Some(b"custom_fail\0"),
        );
        queue_enqueue_request(q, &req_fail);
        queue_enqueue_status(q, status, 1);
        if has_metal {
            queue_enqueue_signal(q, fence_obj as usize, 200);
        }
        queue_enqueue_set_event(q, fail_ev);
        queue_submit(q);

        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 5000),
            WAIT_OBJECT_0
        );
        let mut rf: DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST = std::mem::zeroed();
        let mut nf = 0u32;
        assert_eq!(custom_decomp_get_requests(custom_q, 1, &mut rf, &mut nf), S_OK);
        assert_eq!(nf, 1);
        assert_eq!(rf.compression_format, DSTORAGE_CUSTOM_COMPRESSION_0 + 2);

        // Unknown request ID must fail honestly with E_INVALIDARG.
        assert_eq!(
            custom_decomp_set_results(
                custom_q,
                &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                    id: 0xDEAD_BEEF_CAFE_0000,
                    result: S_OK,
                    _pad0: 0,
                }]
            ),
            E_INVALIDARG
        );

        // Report custom decompression failure HRESULT.
        assert_eq!(
            custom_decomp_set_results(
                custom_q,
                &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                    id: rf.id,
                    result: E_DSTORAGE_DECOMPRESSION_ERROR,
                    _pad0: 0,
                }]
            ),
            S_OK
        );

        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(fail_ev, 5000),
            WAIT_OBJECT_0
        );
        assert!(fail_dst.iter().all(|&b| b == 0x99), "failed custom decomp must not write dst");
        assert!(status_is_complete(status, 1));
        assert_eq!(status_get_hresult(status, 1), E_DSTORAGE_DECOMPRESSION_ERROR);
        if has_metal {
            assert_eq!(Obj::get(fence_obj).f.completed(), 200);
        }
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(err_ev, 0),
            WAIT_OBJECT_0
        );
        let rec = queue_retrieve_error_record(q);
        assert_eq!(rec.failure_count, 1);
        assert_eq!(rec.first_failure.hresult, E_DSTORAGE_DECOMPRESSION_ERROR);
        assert_eq!(rec.first_failure.command_type, DSTORAGE_COMMAND_TYPE_REQUEST);
        assert!(rec.first_failure.params.request.request_name.starts_with(b"custom_fail\0"));

        crate::kernel32::threads::CloseHandle(fail_ev);
        crate::kernel32::threads::CloseHandle(err_ev);
        crate::kernel32::threads::CloseHandle(done_ev);
        crate::kernel32::threads::CloseHandle(custom_ev);
        if has_metal {
            Obj::release(fence_obj);
            crate::d3d12::com::com_release(gpu_buf);
        }
        com_release(status);
        com_release(q);
        com_release(custom_direct);
        com_release(custom_q1);
        com_release(custom_q);
        com_release(factory);
    }
}

/// Known-good Microsoft GDeflate v1 reference vectors generated from synthetic
/// patterns using NVIDIA's MIT-licensed `libdeflate` GDeflate encoder
/// (`BTYPE=0` stored, `BTYPE=1` static Huffman, `BTYPE=2` dynamic Huffman,
/// Deflate64 long match > 258 bytes, and Deflate64 far distance > 32 KiB).
#[test]
fn gdeflate_v1_reference_vectors_and_edge_cases() {
    // 1. Uncompressed stored block (BTYPE=0, 38 bytes)
    const VEC_STORED: &[u8] = &[
        0x04, 0xFB, 0x01, 0x00, 0x99, 0x00, 0x00, 0x00, 0x04, 0x01, 0x00, 0x00, 0x31, 0x01, 0x40,
        0xA2, 0x65, 0x72, 0x00, 0x00, 0x6C, 0x65, 0x00, 0x00, 0x6C, 0x61, 0x00, 0x00, 0x6F, 0x6D,
        0x00, 0x00, 0x20, 0x21, 0x00, 0x00, 0x4D, 0x00, 0x00, 0x00, 0x69, 0x00, 0x00, 0x00, 0x63,
        0x00, 0x00, 0x00, 0x72, 0x00, 0x00, 0x00, 0x6F, 0x00, 0x00, 0x00, 0x73, 0x00, 0x00, 0x00,
        0x6F, 0x00, 0x00, 0x00, 0x66, 0x00, 0x00, 0x00, 0x74, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00,
        0x00, 0x47, 0x00, 0x00, 0x00, 0x44, 0x00, 0x00, 0x00, 0x65, 0x00, 0x00, 0x00, 0x66, 0x00,
        0x00, 0x00, 0x6C, 0x00, 0x00, 0x00, 0x61, 0x00, 0x00, 0x00, 0x74, 0x00, 0x00, 0x00, 0x65,
        0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x76, 0x00, 0x00, 0x00, 0x31, 0x00, 0x00, 0x00,
        0x20, 0x00, 0x00, 0x00, 0x33, 0x00, 0x00, 0x00, 0x32, 0x00, 0x00, 0x00, 0x2D, 0x00, 0x00,
        0x00, 0x73, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ];
    // 2. Static Huffman with 32-way deferred matches (BTYPE=1, 4096 bytes)
    const VEC_STATIC_4K: &[u8] = &[
        0x04, 0xFB, 0x01, 0x00, 0x01, 0x40, 0x00, 0x00, 0x04, 0x01, 0x00, 0x00, 0x73, 0x4F, 0x04, 0x00,
        0x2E, 0xB9, 0x00, 0x00, 0xA9, 0xF1, 0x00, 0x00, 0x69, 0x05, 0x00, 0x00, 0x39, 0x89, 0x00, 0x00,
        0x89, 0x25, 0x00, 0x00, 0x25, 0x40, 0x31, 0x00, 0xA9, 0x79, 0x00, 0x00, 0xF1, 0xF1, 0x00, 0x00,
        0xC6, 0x06, 0x00, 0x00, 0x46, 0x86, 0x00, 0x00, 0xF1, 0x46, 0x00, 0x00, 0xE5, 0xC6, 0x00, 0x00,
        0x89, 0x26, 0x00, 0x00, 0x95, 0xA6, 0x00, 0x00, 0xF1, 0x66, 0x00, 0x00, 0x99, 0xE6, 0x00, 0x00,
        0x79, 0x16, 0x00, 0x00, 0x25, 0x96, 0x00, 0x00, 0xA9, 0x8A, 0x00, 0x00, 0x45, 0x0A, 0x00, 0x00,
        0x39, 0xEE, 0x00, 0x00, 0xA9, 0xA3, 0xC5, 0x0F, 0x89, 0x00, 0x00, 0x00, 0x65, 0x00, 0x00, 0x00,
        0xA9, 0x00, 0x00, 0x00, 0x29, 0x00, 0x00, 0x00, 0xF1, 0x00, 0x00, 0x00, 0xC5, 0x00, 0x00, 0x00,
        0x25, 0x00, 0x00, 0x00, 0x45, 0x00, 0x00, 0x00, 0xA9, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xDA, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    // 3. Dynamic Huffman (BTYPE=2, 1024 bytes, skewed 4-symbol alphabet)
    const VEC_DYNAMIC_1K: &[u8] = &[
        0x04, 0xFB, 0x01, 0x00, 0x01, 0x10, 0x00, 0x00, 0xFC, 0x01, 0x00, 0x00, 0x45, 0x92, 0x31,
        0x1B, 0xD0, 0x73, 0x1D, 0xB3, 0xC3, 0x63, 0xC0, 0x80, 0xCD, 0x11, 0x47, 0xB9, 0xC8, 0x78,
        0x80, 0x73, 0xDB, 0xFF, 0xDC, 0x08, 0x98, 0xE9, 0xD8, 0x1C, 0xAC, 0xE2, 0xA0, 0x43, 0xF0,
        0x1A, 0x57, 0x18, 0xFA, 0x2C, 0x36, 0x2C, 0x88, 0x2F, 0x2E, 0xCC, 0xCA, 0x48, 0xE2, 0x38,
        0xF0, 0x54, 0xC0, 0x28, 0x63, 0xF2, 0x01, 0xA4, 0x38, 0x5B, 0x40, 0x62, 0xED, 0x75, 0x05,
        0xD2, 0x8E, 0xB1, 0xE8, 0x66, 0xEF, 0xBA, 0x95, 0x75, 0x6D, 0x44, 0x2D, 0xC1, 0xED, 0x4E,
        0xE8, 0x75, 0xCC, 0xA3, 0xDC, 0x1D, 0xCA, 0xE2, 0x07, 0x4E, 0x26, 0x7B, 0xF7, 0x54, 0x90,
        0xC4, 0x23, 0x8D, 0xD8, 0xA0, 0xF0, 0x1B, 0xDC, 0xDC, 0x5D, 0xEF, 0x19, 0x62, 0xFC, 0x85,
        0x21, 0x40, 0xBA, 0xB8, 0x21, 0x81, 0xF2, 0xF8, 0x07, 0x14, 0xAA, 0xE3, 0x08, 0x42, 0xC4,
        0xA2, 0x10, 0x9F, 0x36, 0x1A, 0x07, 0xEA, 0x3D, 0x0E, 0xDE, 0xE7, 0xD8, 0x98, 0x00, 0x54,
        0xB8, 0x55, 0x74, 0x6C, 0x82, 0x1C, 0x22, 0xBF, 0xC2, 0xDF, 0x04, 0xED, 0xA0, 0x20, 0xA4,
        0xBD, 0x8A, 0x5E, 0xB0, 0xFD, 0xFF, 0x1F, 0xA3, 0x46, 0x20, 0xED, 0x1A, 0x7B, 0xDF, 0x95,
        0x8E, 0xAA, 0xE5, 0xBC, 0xDA, 0x41, 0xBA, 0x6E, 0x50, 0x52, 0x3B, 0x6F, 0x24, 0x24, 0x32,
        0x07, 0xDB, 0x70, 0xC2, 0x05, 0xDB, 0xF3, 0x9B, 0xC8, 0xEF, 0x63, 0x71, 0xAB, 0xEA, 0x4D,
        0x6E, 0xA1, 0x84, 0x5C, 0x7B, 0x37, 0x98, 0xF2, 0xC4, 0x6F, 0x5A, 0xA2, 0x8C, 0xDF, 0xEC,
        0x84, 0x76, 0xD4, 0xDE, 0x95, 0xAE, 0xF0, 0x2E, 0x06, 0xC5, 0x39, 0x7D, 0x7D, 0x23, 0x12,
        0xA4, 0xD2, 0x48, 0x18, 0xD1, 0x5E, 0x70, 0x1B, 0xA7, 0x0D, 0x8B, 0x24, 0x5D, 0x8C, 0x21,
        0xE0, 0x64, 0xD8, 0x6D, 0x0B, 0xFE, 0xA4, 0x13, 0xC3, 0x9B, 0x85, 0x1F, 0x5D, 0xCE, 0x0E,
        0x4F, 0x21, 0xC8, 0xF4, 0x02, 0x00, 0xA7, 0xD4, 0x41, 0x00, 0xF0, 0x4F, 0x0F, 0x00, 0x73,
        0x47, 0x02, 0x00, 0xEC, 0xFC, 0x01, 0x00, 0x0B, 0xE5, 0x98, 0xD7, 0xAF, 0xC4, 0x01, 0x00,
        0xFD, 0x60, 0x54, 0x01, 0x0B, 0x36, 0x00, 0x00, 0x06, 0x17, 0x00, 0x00, 0x71, 0x00, 0x00,
        0x00, 0xAB, 0x1C, 0x00, 0x00, 0x56, 0x69, 0x65, 0x03, 0x48, 0x00, 0x00, 0x00, 0x10, 0x04,
        0x00, 0x00, 0xD7, 0xED, 0x3E, 0x17, 0xD0, 0x00, 0x00, 0x00, 0xA5, 0x01, 0x00, 0x00, 0x2C,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xE9, 0x28, 0x00,
        0x00, 0xA7, 0x00, 0x00, 0x00, 0x0D, 0x0C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3C, 0x00,
        0x00, 0x00, 0xFD, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    // 4. Deflate64 long match (>258 bytes, symbol 285 with 16 extra bits, 2048 bytes)
    const VEC_DEFLATE64_LONG_MATCH: &[u8] = &[
        0x04, 0xFB, 0x01, 0x00, 0x01, 0x20, 0x00, 0x00, 0x9C, 0x00, 0x00, 0x00, 0x73, 0x04, 0x00,
        0x00, 0x4E, 0x00, 0x00, 0x00, 0xCE, 0x00, 0x00, 0x00, 0x51, 0x00, 0x00, 0x00, 0xA3, 0xF8,
        0x07, 0x00, 0x8A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00,
    ];
    // 5. Deflate64 far distance (>32768 bytes, distance symbol 30 with 14 extra bits, 41000 bytes)
    const VEC_DEFLATE64_FAR_DIST: &[u8] = &[
        0x04, 0xFB, 0x01, 0x00, 0xA1, 0x80, 0x02, 0x00, 0x8C, 0x01, 0x00, 0x00, 0xE3, 0x5E, 0xED, 0xFD,
        0x06, 0x17, 0x0A, 0x04, 0xA1, 0x5F, 0xA7, 0x9A, 0x55, 0x52, 0xBB, 0xA2, 0xF3, 0xED, 0xEF, 0xD7,
        0x47, 0x52, 0x58, 0x96, 0x2F, 0x3B, 0x35, 0x4F, 0x7C, 0xEB, 0xFC, 0xDE, 0xC6, 0x97, 0x8B, 0x85,
        0x11, 0x3F, 0x66, 0x58, 0xB5, 0xB2, 0x7B, 0x63, 0x8B, 0x9C, 0x1E, 0x35, 0xC7, 0xD3, 0xD9, 0x97,
        0x6F, 0x7A, 0x74, 0xCE, 0x82, 0x1B, 0x03, 0x3F, 0x66, 0xD7, 0xCA, 0xC4, 0xD1, 0xBF, 0x67, 0x5B,
        0x0D, 0x0A, 0x07, 0x12, 0x4B, 0x5D, 0x9F, 0xB6, 0xA7, 0xB2, 0xB8, 0x56, 0xEF, 0xFB, 0xF5, 0xCF,
        0x22, 0x5B, 0x42, 0xBE, 0x96, 0x37, 0x2B, 0x25, 0x71, 0xFF, 0xE6, 0xD9, 0xCD, 0xCA, 0x87, 0x93,
        0x2B, 0x3C, 0x5E, 0x74, 0x67, 0x73, 0x79, 0xD7, 0x9F, 0x26, 0x19, 0x5D, 0xE2, 0xDB, 0xC3, 0xBF,
        0x36, 0x77, 0x6A, 0x64, 0x89, 0x8C, 0x0B, 0x1D, 0x6D, 0x6A, 0xC7, 0xD2, 0xBA, 0x5B, 0xFB, 0x34,
        0x36, 0x04, 0x7C, 0x00, 0x5E, 0x2D, 0x15, 0x05, 0x7E, 0xCD, 0xB2, 0x02, 0xCB, 0xEF, 0x8F, 0x07,
        0xB8, 0x3C, 0x69, 0x01, 0x66, 0x72, 0xAE, 0x04, 0xF5, 0xE9, 0x9D, 0x03, 0x37, 0x07, 0x27, 0x02,
        0xDC, 0xA8, 0x48, 0x02, 0xFF, 0xCE, 0x4D, 0x06, 0x29, 0x1D, 0x4A, 0x01, 0xBB, 0x3F, 0x1F, 0x8D,
        0xE4, 0xF0, 0x70, 0x03, 0x4E, 0x34, 0x1C, 0x26, 0xB6, 0x85, 0x39, 0x02, 0xDF, 0xAE, 0x1E, 0xE5,
        0x18, 0x16, 0x00, 0x00, 0xAA, 0x1E, 0x05, 0x00, 0x79, 0xBD, 0x02, 0x00, 0xE7, 0xF3, 0x03, 0x00,
        0x4C, 0x31, 0x01, 0x00, 0x77, 0x46, 0x02, 0x00, 0xDD, 0xAB, 0x03, 0x00, 0x99, 0x17, 0x03, 0x00,
        0x68, 0x9C, 0x00, 0x00, 0xFA, 0xBE, 0x05, 0x00, 0x2A, 0x12, 0x02, 0x00, 0x4F, 0x37, 0x07, 0x00,
        0xF6, 0xC4, 0x00, 0x00, 0x1F, 0x36, 0x02, 0x00, 0xD8, 0x96, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xDB, 0xC4, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xEF, 0x87, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];

    // Check VEC_STORED
    let expected_stored = b"Hello Microsoft GDeflate v1 32-stream!";
    assert_eq!(decompress_gdeflate_to_vec(VEC_STORED).unwrap(), expected_stored);

    // Check VEC_STATIC_4K
    let pattern = b"GDeflate_32_way_interleaved_stream_pattern_0123456789! ";
    let expected_static: Vec<u8> = (0..4096).map(|i| pattern[i % pattern.len()]).collect();
    assert_eq!(decompress_gdeflate_to_vec(VEC_STATIC_4K).unwrap(), expected_static);

    // Check VEC_DYNAMIC_1K (exercises BTYPE=2 precode + RLE lens + dynamic litlen/offset trees)
    let alpha = [b'A', b'A', b'A', b'A', b'B', b'B', b'C', b'D'];
    let mut x = 0xCAFE_BABEu32;
    let mut expected_dyn = Vec::with_capacity(1024);
    for _ in 0..1024 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        expected_dyn.push(alpha[(x & 7) as usize]);
    }
    assert_eq!(decompress_gdeflate_to_vec(VEC_DYNAMIC_1K).unwrap(), expected_dyn);

    // Check VEC_DEFLATE64_LONG_MATCH (symbol 285 with 16 extra bits)
    let mut expected_long = vec![b'Z'; 2048];
    expected_long[0] = b'A';
    expected_long[1] = b'B';
    expected_long[2] = b'C';
    expected_long[2047] = b'!';
    assert_eq!(
        decompress_gdeflate_to_vec(VEC_DEFLATE64_LONG_MATCH).unwrap(),
        expected_long
    );

    // Check VEC_DEFLATE64_FAR_DIST (distance 40000 > 32768 via Deflate64 distance sym 30)
    let mut expected_far = vec![0x41u8; 41000];
    for i in 0..200 {
        expected_far[i] = ((i * 37 + 11) & 0xFF) as u8;
    }
    for i in 200..40000 {
        expected_far[i] = b'a' + (i % 4) as u8;
    }
    expected_far.copy_within(0..200, 40000);
    assert_eq!(
        decompress_gdeflate_to_vec(VEC_DEFLATE64_FAR_DIST).unwrap(),
        expected_far
    );

    // Mid-stream corruption in dynamic Huffman tree header must return E_DSTORAGE_DECOMPRESSION_ERROR
    let mut corrupt_dyn = VEC_DYNAMIC_1K.to_vec();
    corrupt_dyn[16] ^= 0xFF;
    corrupt_dyn[20] ^= 0xFF;
    assert_eq!(
        decompress_gdeflate_to_vec(&corrupt_dyn),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // Truncated dynamic Huffman payload (missing active bitstream bytes) must fail honestly
    let mut trunc_dyn = VEC_DYNAMIC_1K[..120].to_vec();
    let new_tile_len = (trunc_dyn.len() - 12) as u32;
    trunc_dyn[8..12].copy_from_slice(&new_tile_len.to_le_bytes());
    let mut untouched = vec![0x3Cu8; 1024];
    assert_eq!(
        decompress_gdeflate(&trunc_dyn, &mut untouched),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );
    assert!(untouched.iter().all(|&b| b == 0x3C));

    // Compactly trimmed stream (trailing post-EOB zero padding stripped right after lane 6's
    // 7-bit EOB byte at offset 36) must still decode, while stripping that EOB byte must fail.
    let mut trimmed = VEC_DEFLATE64_LONG_MATCH[..37].to_vec();
    let trimmed_tile_len = (trimmed.len() - 12) as u32;
    trimmed[8..12].copy_from_slice(&trimmed_tile_len.to_le_bytes());
    assert_eq!(decompress_gdeflate_to_vec(&trimmed).unwrap(), expected_long);

    let mut over_trimmed = trimmed[..trimmed.len() - 1].to_vec();
    let over_len = (over_trimmed.len() - 12) as u32;
    over_trimmed[8..12].copy_from_slice(&over_len.to_le_bytes());
    assert_eq!(
        decompress_gdeflate_to_vec(&over_trimmed),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // Same boundary check on VEC_STATIC_4K: lane 22's 9-bit offset (0x00DA) occupies bytes
    // 228..=229, so length 230 succeeds while length 229 fails honestly.
    let mut trimmed_static = VEC_STATIC_4K[..230].to_vec();
    let ts_len = (trimmed_static.len() - 12) as u32;
    trimmed_static[8..12].copy_from_slice(&ts_len.to_le_bytes());
    assert_eq!(
        decompress_gdeflate_to_vec(&trimmed_static).unwrap(),
        expected_static
    );
    let mut over_static = VEC_STATIC_4K[..229].to_vec();
    let os_len = (over_static.len() - 12) as u32;
    over_static[8..12].copy_from_slice(&os_len.to_le_bytes());
    assert_eq!(
        decompress_gdeflate_to_vec(&over_static),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // Our compressor must also round-trip long matches (>258B), far distances (>32 KiB),
    // and incompressible 64 KiB tiles (multi-block uncompressed stored split at 65535 + 1).
    for sample in [&expected_stored[..], &expected_static, &expected_dyn, &expected_long, &expected_far] {
        let comp = compress_gdeflate(sample, DSTORAGE_COMPRESSION_DEFAULT).unwrap();
        assert!(comp.len() <= compress_gdeflate_bound(sample.len()));
        assert_eq!(decompress_gdeflate_to_vec(&comp).unwrap(), sample);
    }
    // Exact 64 KiB pseudorandom tile forces multi-block uncompressed stored encoding (65535 + 1)
    let mut rand_64k = Vec::with_capacity(GDEFLATE_TILE_SIZE);
    let mut s = 0x1234_5678_9ABC_DEF0u64;
    for _ in 0..GDEFLATE_TILE_SIZE {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        rand_64k.push(s as u8);
    }
    let comp_rand = compress_gdeflate(&rand_64k, DSTORAGE_COMPRESSION_FASTEST).unwrap();
    assert!(comp_rand.len() <= compress_gdeflate_bound(rand_64k.len()));
    assert_eq!(decompress_gdeflate_to_vec(&comp_rand).unwrap(), rand_64k);
}

#[test]
fn gdeflate_parallel_multi_tile_roundtrip_and_corrupt_tile_atomicity() {
    // 17 tiles = 16 full 64 KiB tiles + 13,579-byte partial tail (>= 4 tiles triggers
    // parallel multi-tile decode on the shared DirectStorage worker pool).
    let plain = make_mixed_test_data(16 * GDEFLATE_TILE_SIZE + 13_579);
    let comp = compress_gdeflate(&plain, DSTORAGE_COMPRESSION_DEFAULT).unwrap();

    // Parallel decompress_gdeflate_to_vec matches bit-for-bit.
    let decoded_vec = decompress_gdeflate_to_vec(&comp).unwrap();
    assert_eq!(decoded_vec, plain);

    // Parallel decompress_gdeflate into caller buffer matches bit-for-bit.
    let mut dst = vec![0x5Au8; plain.len()];
    assert_eq!(decompress_gdeflate(&comp, &mut dst).unwrap(), plain.len());
    assert_eq!(dst, plain);

    // Corrupt a single tile in the middle (tile 9) and verify honest atomic failure:
    // decompress_gdeflate returns E_DSTORAGE_DECOMPRESSION_ERROR and leaves dst untouched.
    let mut corrupt = comp.clone();
    let num_tiles = u16::from_le_bytes([corrupt[2], corrupt[3]]) as usize;
    assert_eq!(num_tiles, 17);
    let data_start = GDEFLATE_HEADER_SIZE + num_tiles * 4;
    let tile9_rel = u32::from_le_bytes(
        corrupt[GDEFLATE_HEADER_SIZE + 9 * 4..GDEFLATE_HEADER_SIZE + 10 * 4]
            .try_into()
            .unwrap(),
    ) as usize;
    let tile10_rel = u32::from_le_bytes(
        corrupt[GDEFLATE_HEADER_SIZE + 10 * 4..GDEFLATE_HEADER_SIZE + 11 * 4]
            .try_into()
            .unwrap(),
    ) as usize;
    for b in &mut corrupt[data_start + tile9_rel..data_start + tile10_rel] {
        *b = 0xFF;
    }
    let mut intact = vec![0xA5u8; plain.len()];
    assert_eq!(
        decompress_gdeflate(&corrupt, &mut intact),
        Err(E_DSTORAGE_DECOMPRESSION_ERROR)
    );
    assert!(
        intact.iter().all(|&b| b == 0xA5),
        "failed multi-tile GDeflate must leave caller destination buffer untouched"
    );
}

#[test]
fn dstorage_parallel_batch_preserves_fifo_error_order_and_concurrent_file_reads() {
    unsafe {
        let mut factory = 0usize;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        let file_desc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_FILE as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: b"parallel-fifo-q\0".as_ptr(),
            device: 0,
        };
        let mut q = 0usize;
        let mut status = 0usize;
        assert_eq!(factory_create_queue(factory, &file_desc, 0, &mut q), S_OK);
        assert_eq!(factory_create_status_array(factory, 4, 0, &mut status), S_OK);

        // Build one archive file containing 10 distinct multi-tile GDeflate entries
        // plus 2 corrupt entries at indices 3 and 7.
        let tmp_path = std::env::temp_dir().join(format!(
            "dstorage_parallel_fifo_{}_{}.bin",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut blob = Vec::new();
        let mut slices: Vec<(u64, u32, Vec<u8>, bool)> = Vec::new();
        for i in 0..12usize {
            let mut plain = make_mixed_test_data(90_000 + i * 7_111);
            for b in &mut plain {
                *b = b.wrapping_add(i as u8);
            }
            let is_corrupt = i == 3 || i == 7;
            let comp = if is_corrupt {
                vec![0xDEu8; 256]
            } else {
                compress_gdeflate(&plain, DSTORAGE_COMPRESSION_FASTEST).unwrap()
            };
            let off = blob.len() as u64;
            blob.extend_from_slice(&comp);
            slices.push((off, comp.len() as u32, plain, is_corrupt));
        }
        std::fs::write(&tmp_path, &blob).unwrap();

        let mut ds_file = 0usize;
        let tmp_str = tmp_path.to_string_lossy().into_owned();
        assert_eq!(factory_open_file(factory, &tmp_str, 0, &mut ds_file), S_OK);

        let mut dsts: Vec<Vec<u8>> = slices
            .iter()
            .map(|(_, _, p, _)| vec![0x33u8; p.len()])
            .collect();

        // Batch 0 (items 0..=2): all valid -> S_OK.
        for i in 0..3 {
            let (off, sz, ref plain, _) = slices[i];
            let req = make_file_to_mem_request(
                DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                ds_file,
                off,
                sz,
                &mut dsts[i],
                plain.len() as u32,
                i as u64,
            );
            queue_enqueue_request(q, &req);
        }
        queue_enqueue_status(q, status, 0);

        // Batch 1 (items 3..=11): item 3 is corrupt GDeflate, item 7 is corrupt GDeflate;
        // parallel preparation must still report item 3 as first_failure and deliver all
        // valid items bit-identically.
        for i in 3..12 {
            let (off, sz, ref plain, _) = slices[i];
            let mut req = make_file_to_mem_request(
                DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                ds_file,
                off,
                sz,
                &mut dsts[i],
                plain.len() as u32,
                i as u64,
            );
            if i == 3 {
                req.name = b"first_bad_req\0".as_ptr();
            } else if i == 7 {
                req.name = b"second_bad_req\0".as_ptr();
            }
            queue_enqueue_request(q, &req);
        }
        queue_enqueue_status(q, status, 1);

        queue_submit(q);
        wait_status_complete(status, 1, 10_000);

        assert!(status_is_complete(status, 0));
        assert_eq!(status_get_hresult(status, 0), S_OK);
        assert!(status_is_complete(status, 1));
        assert_eq!(status_get_hresult(status, 1), E_DSTORAGE_DECOMPRESSION_ERROR);

        for i in 0..12 {
            let (_, _, ref plain, is_corrupt) = slices[i];
            if is_corrupt {
                assert!(dsts[i].iter().all(|&b| b == 0x33));
            } else {
                assert_eq!(dsts[i], *plain, "parallel file request {i} data mismatch");
            }
        }

        let err_rec = queue_retrieve_error_record(q);
        assert_eq!(err_rec.failure_count, 2);
        assert_eq!(err_rec.first_failure.hresult, E_DSTORAGE_DECOMPRESSION_ERROR);
        assert!(err_rec.first_failure.params.request.request_name.starts_with(b"first_bad_req\0"));
        assert_eq!(queue_query(q).empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY);

        com_release(ds_file);
        com_release(status);
        com_release(q);
        com_release(factory);
        let _ = std::fs::remove_file(&tmp_path);
    }
}

#[test]
fn dstorage_staging_ring_wraparound_and_overflow_gpu_readback() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut factory = 0usize;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        // Set a small 4 MiB staging ring (4 x 1 MiB segments) so we exercise both
        // multi-slot wraparound (> 4 MiB total) and > 1 MiB single-upload overflow.
        let set_staging: unsafe extern "win64" fn(usize, u32) -> i32 =
            std::mem::transmute(vtbl_entry(factory, 7));
        assert_eq!(set_staging(factory, 4 * 1024 * 1024), S_OK);

        let desc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: b"ring-wrap-q\0".as_ptr(),
            device: 0,
        };
        let mut q = 0usize;
        assert_eq!(factory_create_queue(factory, &desc, 0, &mut q), S_OK);

        let hp = HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        };
        // 16 MiB destination GPU buffer:
        //   - 4 x 512 KiB ring uploads (2 MiB)
        //   - 5 consecutive 2 MiB overflow uploads (10 MiB total > 4 MiB staging budget,
        //     forcing incremental submit + overflow slot reclamation)
        //   - 4 x 512 KiB ring uploads (2 MiB) across wraparound.
        let total_size = 16 * 1024 * 1024u64;
        let buf_desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: total_size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            ..Default::default()
        };
        let mut gpu_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crate::d3d12::resource::create_committed(
                &hp,
                0,
                &buf_desc,
                0,
                std::ptr::null(),
                &crate::d3d12::vtables::IID_ID3D12Resource,
                &mut gpu_buf,
            ),
            S_OK
        );
        let mtl_fence = d3d12_metal::metal::fence::Fence::new(0).unwrap();
        let fence_obj = Obj::new(crate::d3d12::fence::Fence::standalone(mtl_fence, 0));

        let mut chunks: Vec<(u64, Vec<u8>, Vec<u8>)> = Vec::new();
        let mut offset = 0u64;
        for i in 0..13usize {
            let sz = if (4..9).contains(&i) {
                2 * 1024 * 1024
            } else {
                512 * 1024
            };
            let mut plain = make_mixed_test_data(sz);
            plain[0] = i as u8;
            plain[sz - 1] = (i as u8).wrapping_mul(17);
            let comp = compress_gdeflate(&plain, DSTORAGE_COMPRESSION_FASTEST).unwrap();
            chunks.push((offset, plain, comp));
            offset += sz as u64;
        }

        for (i, &(off, ref plain, ref comp)) in chunks.iter().enumerate() {
            let mut req = DSTORAGE_REQUEST {
                options: DSTORAGE_REQUEST_OPTIONS::new(
                    DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                    DSTORAGE_REQUEST_SOURCE_MEMORY,
                    DSTORAGE_REQUEST_DESTINATION_BUFFER,
                ),
                source: [0u8; 24],
                destination: [0u8; 40],
                uncompressed_size: plain.len() as u32,
                _pad0: 0,
                cancellation_tag: i as u64,
                name: std::ptr::null(),
            };
            req.source[0..8].copy_from_slice(&(comp.as_ptr() as u64).to_le_bytes());
            req.source[8..12].copy_from_slice(&(comp.len() as u32).to_le_bytes());
            req.destination[0..8].copy_from_slice(&(gpu_buf as u64).to_le_bytes());
            req.destination[8..16].copy_from_slice(&off.to_le_bytes());
            req.destination[16..20].copy_from_slice(&(plain.len() as u32).to_le_bytes());
            queue_enqueue_request(q, &req);
            // Interleave GPU-side fence signals to test non-blocking CopyUploader::signal_fence_gpu.
            if i == 5 {
                queue_enqueue_signal(q, fence_obj as usize, 1);
            }
        }
        queue_enqueue_signal(q, fence_obj as usize, 2);

        queue_submit(q);
        Obj::get(fence_obj).f.wait_cpu(2, u64::MAX);
        assert_eq!(Obj::get(fence_obj).f.completed(), 2);
        assert_eq!(queue_retrieve_error_record(q).failure_count, 0);

        let res_ref = crate::d3d12::resource::from_ptr(gpu_buf).unwrap();
        for (i, &(off, ref plain, _)) in chunks.iter().enumerate() {
            let landed = res_ref.r.cpu_bytes(off, plain.len()).unwrap();
            assert_eq!(landed, *plain, "ring/overflow GPU chunk {i} mismatch");
        }

        // Verify Close() after a trailing GPU upload without an explicit status/fence
        // wait drains outstanding GPU copies cleanly before tearing down staging buffers.
        let (off, ref plain, ref comp) = chunks[4];
        let mut trailing_req = DSTORAGE_REQUEST {
            options: DSTORAGE_REQUEST_OPTIONS::new(
                DSTORAGE_COMPRESSION_FORMAT_GDEFLATE,
                DSTORAGE_REQUEST_SOURCE_MEMORY,
                DSTORAGE_REQUEST_DESTINATION_BUFFER,
            ),
            source: [0u8; 24],
            destination: [0u8; 40],
            uncompressed_size: plain.len() as u32,
            _pad0: 0,
            cancellation_tag: 99,
            name: std::ptr::null(),
        };
        trailing_req.source[0..8].copy_from_slice(&(comp.as_ptr() as u64).to_le_bytes());
        trailing_req.source[8..12].copy_from_slice(&(comp.len() as u32).to_le_bytes());
        trailing_req.destination[0..8].copy_from_slice(&(gpu_buf as u64).to_le_bytes());
        trailing_req.destination[8..16].copy_from_slice(&off.to_le_bytes());
        trailing_req.destination[16..20].copy_from_slice(&(plain.len() as u32).to_le_bytes());
        queue_enqueue_request(q, &trailing_req);
        queue_submit(q);
        queue_close(q);

        // Restore default 32 MiB staging buffer size.
        assert_eq!(set_staging(factory, 32 * 1024 * 1024), S_OK);
        com_release(q);
        Obj::release(fence_obj);
        crate::d3d12::com::com_release(gpu_buf);
        com_release(factory);
    }
}

#[test]
fn dstorage_concurrent_set_request_results_and_close_mid_flight() {
    unsafe {
        let mut factory = 0usize;
        assert_eq!(DStorageGetFactory(0, &mut factory), S_OK);
        let mut custom_q = 0usize;
        assert_eq!(
            com_qi(factory, &IID_IDSTORAGE_CUSTOM_DECOMPRESSION_QUEUE1, &mut custom_q),
            S_OK
        );
        let custom_ev = custom_decomp_get_event(custom_q);

        let qdesc = DSTORAGE_QUEUE_DESC {
            source_type: DSTORAGE_REQUEST_SOURCE_MEMORY as u64,
            capacity: DSTORAGE_MIN_QUEUE_CAPACITY,
            priority: 0,
            _pad0: [0; 5],
            name: b"concurrent-custom-q\0".as_ptr(),
            device: 0,
        };
        let mut q = 0usize;
        let mut status = 0usize;
        assert_eq!(factory_create_queue(factory, &qdesc, 0, &mut q), S_OK);
        assert_eq!(factory_create_status_array(factory, 2, 0, &mut status), S_OK);

        const N: usize = 16;
        let plains: Vec<Vec<u8>> = (0..N)
            .map(|i| {
                let mut v = make_mixed_test_data(4096);
                v[0] = i as u8;
                v
            })
            .collect();
        let encodeds: Vec<Vec<u8>> = plains
            .iter()
            .map(|p| p.iter().map(|&b| b ^ 0x3C).collect())
            .collect();
        let mut dsts: Vec<Vec<u8>> = (0..N).map(|_| vec![0u8; 4096]).collect();
        let mut ignored_dst = vec![0x77u8; 4096];
        let mut pending_dst = vec![0x88u8; 4096];
        let queue = crate::com::ComPtr::from_raw(q as *mut c_void).unwrap();

        for i in 0..N {
            let req = make_mem_to_mem_request(
                DSTORAGE_CUSTOM_COMPRESSION_0,
                &encodeds[i],
                &mut dsts[i],
                4096,
                i as u64,
                None,
            );
            queue_enqueue_request(q, &req);
        }
        queue_enqueue_status(q, status, 0);
        queue_submit(q);

        // Drain all N custom requests as they arrive and complete them concurrently
        // from 4 threads calling SetRequestResults in parallel.
        let mut pulled: Vec<DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST> = Vec::with_capacity(N);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while pulled.len() < N {
            assert!(std::time::Instant::now() < deadline, "timed out pulling custom requests");
            let _ = crate::kernel32::threads::WaitForSingleObject(custom_ev, 50);
            let mut batch: [DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST; N] = std::mem::zeroed();
            let mut got = 0u32;
            assert_eq!(
                custom_decomp_get_requests(custom_q, N as u32, batch.as_mut_ptr(), &mut got),
                S_OK
            );
            pulled.extend_from_slice(&batch[..got as usize]);
        }

        let mut handles = Vec::new();
        for chunk in pulled.chunks(4) {
            let items: Vec<(u64, usize, usize, usize, usize)> = chunk
                .iter()
                .map(|r| {
                    (
                        r.id,
                        r.src_buffer as usize,
                        r.src_size as usize,
                        r.dst_buffer as usize,
                        r.dst_size as usize,
                    )
                })
                .collect();
            let cq = custom_q;
            handles.push(std::thread::spawn(move || {
                for (id, sp, ssz, dp, dsz) in items {
                    let src = std::slice::from_raw_parts(sp as *const u8, ssz);
                    let dst = std::slice::from_raw_parts_mut(dp as *mut u8, dsz);
                    for (d, &s) in dst.iter_mut().zip(src.iter()) {
                        *d = s ^ 0x3C;
                    }
                    assert_eq!(
                        custom_decomp_set_results(
                            cq,
                            &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                                id,
                                result: S_OK,
                                _pad0: 0,
                            }]
                        ),
                        S_OK
                    );
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        wait_status_complete(status, 0, 5000);
        assert_eq!(status_get_hresult(status, 0), S_OK);
        for i in 0..N {
            assert_eq!(dsts[i], plains[i], "concurrent custom decomp item {i} mismatch");
        }
        assert_eq!(queue_query(q).empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY);

        // Close with one callback handed out and another still awaiting collection.
        // The caller retains the first job's buffers until it reports the result.
        let req_close = make_mem_to_mem_request(
            DSTORAGE_CUSTOM_COMPRESSION_0,
            &encodeds[0],
            &mut ignored_dst,
            4096,
            999,
            None,
        );
        queue_enqueue_request(q, &req_close);
        queue_enqueue_request(
            q,
            &make_mem_to_mem_request(
                DSTORAGE_CUSTOM_COMPRESSION_0,
                &encodeds[1],
                &mut pending_dst,
                4096,
                1000,
                None,
            ),
        );
        queue_submit(q);
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 5000),
            WAIT_OBJECT_0
        );
        let mut job: DSTORAGE_CUSTOM_DECOMPRESSION_REQUEST = std::mem::zeroed();
        let mut count = 0;
        assert_eq!(
            custom_decomp_get_requests(custom_q, 1, &mut job, &mut count),
            S_OK
        );
        assert_eq!(count, 1);
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 0),
            WAIT_OBJECT_0
        );
        queue_close(q);
        assert_eq!(
            crate::kernel32::threads::WaitForSingleObject(custom_ev, 0),
            WAIT_TIMEOUT
        );
        assert_eq!((job.src_size, job.dst_size), (4096, 4096));
        let src = std::slice::from_raw_parts(job.src_buffer.cast::<u8>(), 4096);
        let dst = std::slice::from_raw_parts_mut(job.dst_buffer.cast::<u8>(), 4096);
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = s ^ 0x3c;
        }
        assert_eq!(
            custom_decomp_set_results(
                custom_q,
                &[DSTORAGE_CUSTOM_DECOMPRESSION_RESULT {
                    id: job.id,
                    result: S_OK,
                    _pad0: 0,
                }],
            ),
            S_OK
        );
        assert!(ignored_dst.iter().all(|&b| b == 0x77));
        assert!(pending_dst.iter().all(|&b| b == 0x88));
        assert_eq!(queue_query(q).empty_slot_count, DSTORAGE_MIN_QUEUE_CAPACITY);

        crate::kernel32::threads::CloseHandle(custom_ev);
        com_release(status);
        drop(queue);
        com_release(custom_q);
        com_release(factory);
    }
}

#[test]
fn pooled_buf_uninit_zeroed_copy_and_read_exact_at() {
    use super::pool::PooledBuf;
    use std::io::{ErrorKind, Write};

    // Dirty a unique-sized pooled buffer, drop it back into the pool, and confirm
    // `acquire_zeroed` clears recycled bytes so guest decompressors never see them.
    let sz = 131_337usize;
    {
        let mut b = PooledBuf::acquire_zeroed(sz);
        assert!(b.iter().all(|&x| x == 0));
        b.fill(0xA5);
    }
    {
        let b = PooledBuf::acquire_zeroed(sz);
        assert_eq!(b.len(), sz);
        assert!(b.iter().all(|&x| x == 0), "recycled acquire_zeroed must clear stale bytes");
    }

    // `from_copy` initializes without prior zero-fill and returns exact contents.
    let payload: Vec<u8> = (0usize..4099).map(|i| (i.wrapping_mul(37) ^ 0x5A) as u8).collect();
    let copied = PooledBuf::from_copy(&payload);
    assert_eq!(&*copied, payload.as_slice());

    // Dropping `UninitPooledBuf` before `assume_init` recycles safely without exposing garbage.
    {
        let mut u = PooledBuf::acquire_uninit(sz);
        u.as_mut_uninit()[0].write(0xFE);
    }
    assert!(PooledBuf::acquire_zeroed(sz).iter().all(|&x| x == 0));

    // `read_exact_at` reads full slices and returns UnexpectedEof on short reads without UB.
    let tmp = std::env::temp_dir().join(format!("dstorage_pool_test_{}.bin", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp).unwrap();
        f.write_all(&payload).unwrap();
    }
    let f = std::fs::File::open(&tmp).unwrap();
    let got = PooledBuf::read_exact_at(&f, 13, 2500).unwrap();
    assert_eq!(&*got, &payload[13..2513]);
    let err = PooledBuf::read_exact_at(&f, payload.len() as u64 - 10, 64).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
    let _ = std::fs::remove_file(&tmp);

    // Multi-tile GDeflate decode via uninitialized pooled buffer + corrupt stream rejection.
    let raw: Vec<u8> = (0..super::gdeflate::GDEFLATE_TILE_SIZE * 5 + 321)
        .map(|i| ((i / 17).wrapping_mul(13) ^ (i & 0xFF)) as u8)
        .collect();
    let comp = super::gdeflate::compress_gdeflate(&raw, 1).unwrap();
    let dec = super::gdeflate::decompress_gdeflate_to_vec(&comp).unwrap();
    assert_eq!(dec, raw);
    let mut bad = comp.clone();
    if let Some(last) = bad.last_mut() {
        *last ^= 0xFF;
    }
    assert!(super::gdeflate::decompress_gdeflate_to_vec(&bad[..bad.len() - 4]).is_err());
}

#[cfg(target_vendor = "apple")]
#[test]
fn open_file_sets_nocache_only_for_large_files_and_reads_unaligned() {
    use super::queue::{file_nocache_enabled, new_file_obj, NOCACHE_MIN_BYTES};
    use std::io::Write;

    let pid = std::process::id();
    let small_path = std::env::temp_dir().join(format!("dstorage_small_{pid}.bin"));
    let large_path = std::env::temp_dir().join(format!("dstorage_large_{pid}.bin"));
    let small_data = vec![0x33u8; 4096];
    let large_len = NOCACHE_MIN_BYTES as usize + 7777;
    let large_data: Vec<u8> = (0..large_len).map(|i| (i.wrapping_mul(19) as u8) ^ 0xC3).collect();
    std::fs::File::create(&small_path).unwrap().write_all(&small_data).unwrap();
    std::fs::File::create(&large_path).unwrap().write_all(&large_data).unwrap();

    unsafe {
        let small_f = new_file_obj("small.bin".into(), std::fs::File::open(&small_path).unwrap());
        let large_f = new_file_obj("large.bin".into(), std::fs::File::open(&large_path).unwrap());
        assert!(!file_nocache_enabled(small_f), "small file should remain cached");
        assert!(file_nocache_enabled(large_f), "file >= 1 MiB should enable F_NOCACHE");
        com_release(small_f);
        com_release(large_f);
    }

    // Verify F_NOCACHE reads work at unaligned offsets and sizes on APFS.
    let f = std::fs::File::open(&large_path).unwrap();
    unsafe {
        assert_eq!(libc::fcntl(std::os::unix::io::AsRawFd::as_raw_fd(&f), libc::F_NOCACHE, 1), 0);
    }
    let slice = super::pool::PooledBuf::read_exact_at(&f, 4093, 65_541).unwrap();
    assert_eq!(&*slice, &large_data[4093..4093 + 65_541]);
    let _ = std::fs::remove_file(&small_path);
    let _ = std::fs::remove_file(&large_path);
}
