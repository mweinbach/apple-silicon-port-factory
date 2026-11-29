//! Unit tests for `mfplat.dll`.

use super::attributes::{attr_set_double, clear_propvariant_local};

const MF_VIDEO_FORMAT_NV12: Guid = guid("3231564e-0000-0010-8000-00aa00389b71");
use super::buffer::{buf_lock, buf_set_current_length, buf_unlock};
use super::*;
use crate::com::{com_call_qi, com_call_release, IID_IUnknown};
use crate::d3d11::types::{
    D3D11_TEXTURE2D_DESC, DXGI_SAMPLE_DESC, IID_ID3D11Texture2D, IID_IDXGISurface,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::{E_INVALIDARG, FALSE, HANDLE, S_FALSE, TRUE};

unsafe fn vslot<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let vt = std::ptr::read_unaligned(obj as *const *const usize);
    std::mem::transmute_copy(&std::ptr::read_unaligned(vt.add(idx)))
}

#[test]
fn startup_and_shutdown_refcounted() {
    unsafe {
        assert_eq!(MFStartup(0, 0), MF_E_BAD_STARTUP_VERSION);
        assert_eq!(MFStartup(0x0002_0001, 0), MF_E_BAD_STARTUP_VERSION);
        let before = startup_ref_count();
        assert_eq!(MFStartup(MF_VERSION, MFSTARTUP_FULL), S_OK);
        assert_eq!(startup_ref_count(), before + 1);
        assert_eq!(MFStartup((1 << 16) | MF_API_VERSION, MFSTARTUP_NOSOCKET), S_OK);
        assert_eq!(startup_ref_count(), before + 2);
        assert_eq!(MFShutdown(), S_OK);
        assert_eq!(startup_ref_count(), before + 1);
        assert_eq!(MFShutdown(), S_OK);
        assert_eq!(startup_ref_count(), before);
    }
}

#[test]
fn copy_image_positive_and_negative_strides() {
    unsafe {
        // 4x3 image with 2 bytes per row padding in src (stride=6) -> bottom-up dst (stride=-4).
        let src: [u8; 18] = [
            1, 2, 3, 4, 0xAA, 0xBB, // row 0
            5, 6, 7, 8, 0xCC, 0xDD, // row 1
            9, 10, 11, 12, 0xEE, 0xFF, // row 2
        ];
        let mut dst = [0u8; 12];
        // Top-down copy first
        assert_eq!(MFCopyImage(dst.as_mut_ptr(), 4, src.as_ptr(), 6, 4, 3), S_OK);
        assert_eq!(dst, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

        // Negative destination stride (bottom-up flip): row 0 goes to end, row 2 goes to start.
        let mut flipped = [0u8; 12];
        let dst_last_row = flipped.as_mut_ptr().add(8);
        assert_eq!(MFCopyImage(dst_last_row, -4, src.as_ptr(), 6, 4, 3), S_OK);
        assert_eq!(flipped, [9, 10, 11, 12, 5, 6, 7, 8, 1, 2, 3, 4]);

        // Negative source stride back to positive destination restores original order.
        let mut restored = [0u8; 12];
        assert_eq!(
            MFCopyImage(restored.as_mut_ptr(), 4, flipped.as_ptr().add(8), -4, 4, 3),
            S_OK
        );
        assert_eq!(restored, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }
}

#[test]
fn memory_buffer_and_2d_buffer_roundtrip() {
    unsafe {
        let mut buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMemoryBuffer(64, &mut buf), S_OK);
        assert!(!buf.is_null());

        let lock: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
            vslot(buf, 3);
        let unlock: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf, 4);
        let get_cur: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(buf, 5);
        let set_cur: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(buf, 6);
        let get_max: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(buf, 7);

        let mut max_len = 0u32;
        let mut cur_len = 99u32;
        assert_eq!(get_max(buf, &mut max_len), S_OK);
        assert_eq!(max_len, 64);
        assert_eq!(get_cur(buf, &mut cur_len), S_OK);
        assert_eq!(cur_len, 0);
        assert_eq!(set_cur(buf, 65), E_INVALIDARG);
        assert_eq!(set_cur(buf, 16), S_OK);

        let mut ptr: *mut u8 = std::ptr::null_mut();
        assert_eq!(lock(buf, &mut ptr, &mut max_len, &mut cur_len), S_OK);
        assert_eq!(max_len, 64);
        assert_eq!(cur_len, 16);
        for i in 0..16u8 {
            *ptr.add(i as usize) = i.wrapping_mul(3);
        }
        assert_eq!(unlock(buf), S_OK);

        // QI for IMF2DBuffer and verify COM identity round-trip + Lock2D/ContiguousCopyTo.
        let mut buf2d: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(buf, &IID_IMF2DBuffer, &mut buf2d), S_OK);
        assert_ne!(buf2d, buf);
        let mut unk_from_2d: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(buf2d, &IID_IUnknown, &mut unk_from_2d), S_OK);
        assert_eq!(unk_from_2d, buf);
        assert_eq!(com_call_release(unk_from_2d), 2);

        let lock2d: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT =
            vslot(buf2d, 3);
        let unlock2d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf2d, 4);
        let get_s0: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT =
            vslot(buf2d, 5);
        let copy_to: unsafe extern "win64" fn(*mut c_void, *mut u8, u32) -> HRESULT =
            vslot(buf2d, 8);

        let mut s0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        assert_eq!(get_s0(buf2d, &mut s0, &mut pitch), MF_E_INVALIDREQUEST);
        assert_eq!(lock2d(buf2d, &mut s0, &mut pitch), S_OK);
        assert_eq!(pitch, 64);
        assert_eq!(*s0.add(5), 15);
        assert_eq!(get_s0(buf2d, &mut s0, &mut pitch), S_OK);
        assert_eq!(unlock2d(buf2d), S_OK);

        let mut out = [0u8; 64];
        assert_eq!(copy_to(buf2d, out.as_mut_ptr(), 64), S_OK);
        assert_eq!(out[5], 15);

        assert_eq!(com_call_release(buf2d), 1);
        assert_eq!(com_call_release(buf), 0);
    }
}

#[test]
fn attributes_and_media_type_all_value_types() {
    unsafe {
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);

        let k_u32 = guid("10000001-0000-0000-0000-000000000001");
        let k_u64 = guid("10000002-0000-0000-0000-000000000002");
        let k_f64 = guid("10000003-0000-0000-0000-000000000003");
        let k_guid = guid("10000004-0000-0000-0000-000000000004");
        let k_str = guid("10000005-0000-0000-0000-000000000005");
        let k_blob = guid("10000006-0000-0000-0000-000000000006");
        let k_unk = guid("10000007-0000-0000-0000-000000000007");

        let get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt, 7);
        let get_u64: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u64) -> HRESULT =
            vslot(mt, 8);
        let get_f64: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut f64) -> HRESULT =
            vslot(mt, 9);
        let get_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut Guid) -> HRESULT =
            vslot(mt, 10);
        let get_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u16, u32, *mut u32) -> HRESULT =
            vslot(mt, 12);
        let get_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u8, u32, *mut u32) -> HRESULT =
            vslot(mt, 15);
        let get_unk: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(mt, 17);
        let set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT =
            vslot(mt, 21);
        let set_u64: unsafe extern "win64" fn(*mut c_void, *const Guid, u64) -> HRESULT =
            vslot(mt, 22);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt, 24);
        let set_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u16) -> HRESULT =
            vslot(mt, 25);
        let set_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8, u32) -> HRESULT =
            vslot(mt, 26);
        let set_unk: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut c_void) -> HRESULT =
            vslot(mt, 27);
        let lock_store: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(mt, 28);
        let unlock_store: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(mt, 29);
        let get_count: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(mt, 30);
        let copy_all: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(mt, 32);
        let get_major: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT = vslot(mt, 33);
        let is_comp: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT = vslot(mt, 34);
        let is_eq: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT =
            vslot(mt, 35);

        // Reentrant LockStore should not deadlock nested writes.
        assert_eq!(lock_store(mt), S_OK);
        let slot23: usize = vslot(mt, 23);
        assert_eq!(slot23, crate::bridge_entry!(attr_set_double) as usize);
        assert_eq!(set_u32(mt, &k_u32, 0x1234_5678), S_OK);
        assert_eq!(set_u64(mt, &k_u64, 0xDEAD_BEEF_CAFE_BABE), S_OK);
        assert_eq!(attr_set_double(mt as usize, &k_f64, 3.25), S_OK);
        assert_eq!(set_guid(mt, &k_guid, &MF_VIDEO_FORMAT_NV12), S_OK);
        assert_eq!(set_guid(mt, &MF_MT_MAJOR_TYPE, &k_guid), S_OK);
        assert_eq!(set_guid(mt, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12), S_OK);
        let w: Vec<u16> = "HelloMF\0".encode_utf16().collect();
        assert_eq!(set_str(mt, &k_str, w.as_ptr()), S_OK);
        let blob = [10u8, 20, 30, 40, 50];
        assert_eq!(set_blob(mt, &k_blob, blob.as_ptr(), blob.len() as u32), S_OK);

        let mut sub_attr: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut sub_attr, 4), S_OK);
        assert_eq!(set_unk(mt, &k_unk, sub_attr), S_OK);
        assert_eq!(unlock_store(mt), S_OK);

        let mut v32 = 0u32;
        assert_eq!(get_u32(mt, &k_u32, &mut v32), S_OK);
        assert_eq!(v32, 0x1234_5678);
        let mut v64 = 0u64;
        assert_eq!(get_u64(mt, &k_u64, &mut v64), S_OK);
        assert_eq!(v64, 0xDEAD_BEEF_CAFE_BABE);
        let mut vf64 = 0.0f64;
        assert_eq!(get_f64(mt, &k_f64, &mut vf64), S_OK);
        assert!((vf64 - 3.25).abs() < 1e-12);
        let mut vg = Guid::default();
        assert_eq!(get_guid(mt, &k_guid, &mut vg), S_OK);
        assert_eq!(vg, MF_VIDEO_FORMAT_NV12);

        let mut sbuf = [0u16; 16];
        let mut slen = 0u32;
        assert_eq!(get_str(mt, &k_str, sbuf.as_mut_ptr(), 16, &mut slen), S_OK);
        assert_eq!(slen, 7);
        assert_eq!(String::from_utf16_lossy(&sbuf[..7]), "HelloMF");

        let mut bbuf = [0u8; 8];
        let mut blen = 0u32;
        assert_eq!(
            get_blob(mt, &k_blob, bbuf.as_mut_ptr(), 2, &mut blen),
            STRSAFE_E_INSUFFICIENT_BUFFER
        );
        assert_eq!(blen, 5);
        assert_eq!(get_blob(mt, &k_blob, bbuf.as_mut_ptr(), 8, &mut blen), S_OK);
        assert_eq!(&bbuf[..5], &blob);

        let mut got_unk: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_unk(mt, &k_unk, &IID_IMFAttributes, &mut got_unk), S_OK);
        assert_eq!(got_unk, sub_attr);
        assert_eq!(com_call_release(got_unk), 2);

        // MediaType methods
        let mut major = Guid::default();
        assert_eq!(get_major(mt, &mut major), S_OK);
        assert_eq!(major, k_guid);
        // Without MF_MT_ALL_SAMPLES_INDEPENDENT set, Windows treats the format as compressed (TRUE);
        // setting MF_MT_ALL_SAMPLES_INDEPENDENT = 1 marks it uncompressed (FALSE).
        let mut comp = FALSE;
        assert_eq!(is_comp(mt, &mut comp), S_OK);
        assert_eq!(comp, TRUE);
        assert_eq!(set_u32(mt, &MF_MT_ALL_SAMPLES_INDEPENDENT, 1), S_OK);
        assert_eq!(is_comp(mt, &mut comp), S_OK);
        assert_eq!(comp, FALSE);

        // CopyAllItems into another IMFMediaType + IsEqual
        let mut mt2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt2), S_OK);
        assert_eq!(copy_all(mt, mt2), S_OK);
        let mut cnt = 0u32;
        assert_eq!(get_count(mt2, &mut cnt), S_OK);
        assert_eq!(cnt, 10);
        let mut eq_flags = 0u32;
        assert_eq!(is_eq(mt, mt2, &mut eq_flags), S_OK);
        assert_eq!(
            eq_flags,
            MF_MEDIATYPE_EQUAL_MAJOR_TYPES
                | MF_MEDIATYPE_EQUAL_FORMAT_TYPES
                | MF_MEDIATYPE_EQUAL_FORMAT_DATA
                | MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA
        );

        // Exercise GetItem/SetItem (PROPVARIANT), GetItemType, Compare, CompareItem,
        // GetAllocatedString, GetAllocatedBlob, GetItemByIndex, DeleteItem, DeleteAllItems.
        let get_item: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u8) -> HRESULT =
            vslot(mt, 3);
        let get_type: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt, 4);
        let cmp_item: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8, *mut BOOL) -> HRESULT =
            vslot(mt, 5);
        let cmp_all: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut BOOL) -> HRESULT =
            vslot(mt, 6);
        let get_str_len: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt, 11);
        let get_alloc_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut u16, *mut u32) -> HRESULT =
            vslot(mt, 13);
        let get_blob_sz: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt, 14);
        let get_alloc_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut u8, *mut u32) -> HRESULT =
            vslot(mt, 16);
        let set_item: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT =
            vslot(mt, 18);
        let del_item: unsafe extern "win64" fn(*mut c_void, *const Guid) -> HRESULT = vslot(mt, 19);
        let del_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(mt, 20);
        let get_by_idx: unsafe extern "win64" fn(*mut c_void, u32, *mut Guid, *mut u8) -> HRESULT =
            vslot(mt, 31);

        let mut ty = 0u32;
        assert_eq!(get_type(mt, &k_str, &mut ty), S_OK);
        assert_eq!(ty, MF_ATTRIBUTE_STRING);
        let mut pv = [0u8; 24];
        assert_eq!(get_item(mt, &k_str, pv.as_mut_ptr()), S_OK);
        let mut eq_b = FALSE;
        assert_eq!(cmp_item(mt, &k_str, pv.as_ptr(), &mut eq_b), S_OK);
        assert_eq!(eq_b, TRUE);
        let k_copy = guid("10000099-0000-0000-0000-000000000099");
        assert_eq!(set_item(mt2, &k_copy, pv.as_ptr()), S_OK);
        clear_propvariant_local(pv.as_mut_ptr());

        let mut match_b = FALSE;
        assert_eq!(cmp_all(mt, mt2, MF_ATTRIBUTES_MATCH_OUR_ITEMS, &mut match_b), S_OK);
        assert_eq!(match_b, TRUE);
        assert_eq!(cmp_all(mt, mt2, MF_ATTRIBUTES_MATCH_ALL_ITEMS, &mut match_b), S_OK);
        assert_eq!(match_b, FALSE);

        let mut slen2 = 0u32;
        assert_eq!(get_str_len(mt, &k_str, &mut slen2), S_OK);
        assert_eq!(slen2, 7);
        let mut alloc_s: *mut u16 = std::ptr::null_mut();
        let mut alloc_slen = 0u32;
        assert_eq!(get_alloc_str(mt, &k_str, &mut alloc_s, &mut alloc_slen), S_OK);
        assert_eq!(alloc_slen, 7);
        assert_eq!(String::from_utf16_lossy(std::slice::from_raw_parts(alloc_s, 7)), "HelloMF");
        CoTaskMemFree(alloc_s as *mut c_void);

        let mut bsz = 0u32;
        assert_eq!(get_blob_sz(mt, &k_blob, &mut bsz), S_OK);
        assert_eq!(bsz, 5);
        let mut alloc_b: *mut u8 = std::ptr::null_mut();
        let mut alloc_bsz = 0u32;
        assert_eq!(get_alloc_blob(mt, &k_blob, &mut alloc_b, &mut alloc_bsz), S_OK);
        assert_eq!(alloc_bsz, 5);
        assert_eq!(std::slice::from_raw_parts(alloc_b, 5), &blob);
        CoTaskMemFree(alloc_b as *mut c_void);

        let mut idx_key = Guid::default();
        assert_eq!(get_by_idx(mt, 0, &mut idx_key, std::ptr::null_mut()), S_OK);
        assert_eq!(idx_key, k_u32);

        assert_eq!(del_item(mt2, &k_copy), S_OK);
        assert_eq!(get_type(mt2, &k_copy, &mut ty), MF_E_ATTRIBUTENOTFOUND);
        assert_eq!(del_all(mt2), S_OK);
        assert_eq!(get_count(mt2, &mut cnt), S_OK);
        assert_eq!(cnt, 0);

        assert_eq!(com_call_release(mt2), 0);
        assert_eq!(com_call_release(mt), 0);
        assert_eq!(com_call_release(sub_attr), 0);
    }
}

#[test]
fn aligned_and_2d_media_buffer_top_down_and_bottom_up() {
    unsafe {
        let mut abuf = std::ptr::null_mut();
        assert_eq!(MFCreateAlignedMemoryBuffer(128, 255, &mut abuf), S_OK);
        let (aptr, amax, _) = buf_lock(abuf).unwrap();
        assert_eq!(amax, 128);
        assert_eq!((aptr as usize) % 256, 0);
        assert_eq!(buf_unlock(abuf), S_OK);
        assert_eq!(com_call_release(abuf), 0);

        // 4x3 RGBA8 bottom-up 2D buffer (row_bytes = 16, height = 3)
        let mut bu_m = std::ptr::null_mut();
        let mut td_m = std::ptr::null_mut();
        assert_eq!(MFCreate2DMediaBuffer(4, 3, 21, TRUE, &mut bu_m), S_OK);
        assert_eq!(MFCreate2DMediaBuffer(4, 3, 21, FALSE, &mut td_m), S_OK);

        let mut bu2d = std::ptr::null_mut();
        let mut td2d = std::ptr::null_mut();
        assert_eq!(com_call_qi(bu_m, &IID_IMF2DBuffer2, &mut bu2d), S_OK);
        assert_eq!(com_call_qi(td_m, &IID_IMF2DBuffer2, &mut td2d), S_OK);

        let is_contig: unsafe extern "win64" fn(*mut c_void, *mut BOOL) -> HRESULT = vslot(bu2d, 6);
        let get_clen: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(bu2d, 7);
        let copy_to: unsafe extern "win64" fn(*mut c_void, *mut u8, u32) -> HRESULT =
            vslot(bu2d, 8);
        let copy_from: unsafe extern "win64" fn(*mut c_void, *const u8, u32) -> HRESULT =
            vslot(bu2d, 9);
        let lock2d_sz: unsafe extern "win64" fn(
            *mut c_void,
            u32,
            *mut *mut u8,
            *mut i32,
            *mut *mut u8,
            *mut u32,
        ) -> HRESULT = vslot(bu2d, 10);
        let unlock2d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(bu2d, 4);
        let copy2d_to: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            vslot(bu2d, 11);

        let mut cflag = TRUE;
        assert_eq!(is_contig(bu2d, &mut cflag), S_OK);
        assert_eq!(cflag, FALSE);
        assert_eq!(is_contig(td2d, &mut cflag), S_OK);
        assert_eq!(cflag, TRUE);

        let mut clen = 0u32;
        assert_eq!(get_clen(bu2d, &mut clen), S_OK);
        assert_eq!(clen, 48);

        let src: Vec<u8> = (0u8..48).collect();
        assert_eq!(copy_from(bu2d, src.as_ptr(), 48), S_OK);

        let mut scan0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        let mut start = std::ptr::null_mut();
        let mut blen = 0u32;
        assert_eq!(lock2d_sz(bu2d, 0, &mut scan0, &mut pitch, &mut start, &mut blen), S_OK);
        assert_eq!(pitch, -16);
        assert_eq!(blen, 48);
        assert_eq!(scan0, start.add(32));
        assert_eq!(std::slice::from_raw_parts(scan0, 16), &src[0..16]);
        assert_eq!(std::slice::from_raw_parts(start, 16), &src[32..48]);
        assert_eq!(unlock2d(bu2d), S_OK);

        // Copy2DTo from bottom-up -> top-down, then ContiguousCopyTo back out.
        assert_eq!(copy2d_to(bu2d, td2d), S_OK);
        let mut out = [0u8; 48];
        assert_eq!(copy_to(td2d, out.as_mut_ptr(), 48), S_OK);
        assert_eq!(out.as_slice(), src.as_slice());

        assert_eq!(com_call_release(bu2d), 1);
        assert_eq!(com_call_release(bu_m), 0);
        assert_eq!(com_call_release(td2d), 1);
        assert_eq!(com_call_release(td_m), 0);
    }
}

#[test]
fn sample_buffers_flatten_timestamps_and_attributes() {
    unsafe {
        let mut sample: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut sample), S_OK);

        let get_flags: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
            vslot(sample, 33);
        let set_flags: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(sample, 34);
        let get_time: unsafe extern "win64" fn(*mut c_void, *mut i64) -> HRESULT =
            vslot(sample, 35);
        let set_time: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(sample, 36);
        let get_dur: unsafe extern "win64" fn(*mut c_void, *mut i64) -> HRESULT = vslot(sample, 37);
        let set_dur: unsafe extern "win64" fn(*mut c_void, i64) -> HRESULT = vslot(sample, 38);
        let get_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sample, 39);
        let get_by_idx: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            vslot(sample, 40);
        let convert: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            vslot(sample, 41);
        let add_buf: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            vslot(sample, 42);
        let rem_by_idx: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(sample, 43);
        let rem_all: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(sample, 44);
        let get_total: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
            vslot(sample, 45);
        let copy_to_buf: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            vslot(sample, 46);
        let set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT =
            vslot(sample, 21);
        let get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(sample, 7);

        let mut flags = 99u32;
        assert_eq!(get_flags(sample, &mut flags), S_OK);
        assert_eq!(flags, 0);
        assert_eq!(set_flags(sample, 0x5A), S_OK);
        assert_eq!(get_flags(sample, &mut flags), S_OK);
        assert_eq!(flags, 0x5A);

        let mut t = 0i64;
        assert_eq!(get_time(sample, &mut t), MF_E_NO_SAMPLE_TIMESTAMP);
        assert_eq!(get_dur(sample, &mut t), MF_E_NO_SAMPLE_DURATION);
        assert_eq!(set_time(sample, 100_000), S_OK);
        assert_eq!(set_dur(sample, 333_333), S_OK);
        assert_eq!(get_time(sample, &mut t), S_OK);
        assert_eq!(t, 100_000);
        assert_eq!(get_dur(sample, &mut t), S_OK);
        assert_eq!(t, 333_333);

        // Inherited IMFAttributes on IMFSample
        let k = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
        assert_eq!(set_u32(sample, &k, 77), S_OK);
        let mut v = 0u32;
        assert_eq!(get_u32(sample, &k, &mut v), S_OK);
        assert_eq!(v, 77);

        // Create two buffers and flatten via ConvertToContiguousBuffer
        let mut b1 = std::ptr::null_mut();
        let mut b2 = std::ptr::null_mut();
        assert_eq!(MFCreateMemoryBuffer(8, &mut b1), S_OK);
        assert_eq!(MFCreateMemoryBuffer(8, &mut b2), S_OK);
        let (p1, _, _) = buf_lock(b1).unwrap();
        std::ptr::copy_nonoverlapping([1u8, 2, 3, 4].as_ptr(), p1, 4);
        assert_eq!(buf_unlock(b1), S_OK);
        assert_eq!(buf_set_current_length(b1, 4), S_OK);

        let (p2, _, _) = buf_lock(b2).unwrap();
        std::ptr::copy_nonoverlapping([5u8, 6, 7].as_ptr(), p2, 3);
        assert_eq!(buf_unlock(b2), S_OK);
        assert_eq!(buf_set_current_length(b2, 3), S_OK);

        assert_eq!(add_buf(sample, b1), S_OK);
        assert_eq!(add_buf(sample, b2), S_OK);
        assert_eq!(com_call_release(b1), 1);
        assert_eq!(com_call_release(b2), 1);

        let mut cnt = 0u32;
        assert_eq!(get_cnt(sample, &mut cnt), S_OK);
        assert_eq!(cnt, 2);
        let mut total = 0u32;
        assert_eq!(get_total(sample, &mut total), S_OK);
        assert_eq!(total, 7);

        // GetBufferByIndex + CopyToBuffer (small buffer fails, 8-byte succeeds)
        let mut got0 = std::ptr::null_mut();
        assert_eq!(get_by_idx(sample, 0, &mut got0), S_OK);
        assert_eq!(got0, b1);
        assert_eq!(com_call_release(got0), 1);

        let mut small_dst = std::ptr::null_mut();
        let mut ok_dst = std::ptr::null_mut();
        assert_eq!(MFCreateMemoryBuffer(4, &mut small_dst), S_OK);
        assert_eq!(MFCreateMemoryBuffer(8, &mut ok_dst), S_OK);
        assert_eq!(copy_to_buf(sample, small_dst), MF_E_BUFFERTOOSMALL);
        assert_eq!(copy_to_buf(sample, ok_dst), S_OK);
        let (po, _, cur_o) = buf_lock(ok_dst).unwrap();
        assert_eq!(cur_o, 7);
        assert_eq!(std::slice::from_raw_parts(po, 7), &[1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(buf_unlock(ok_dst), S_OK);
        assert_eq!(com_call_release(small_dst), 0);
        assert_eq!(com_call_release(ok_dst), 0);

        let mut flat = std::ptr::null_mut();
        assert_eq!(convert(sample, &mut flat), S_OK);
        assert_eq!(get_cnt(sample, &mut cnt), S_OK);
        assert_eq!(cnt, 1);

        let (pf, _, cur) = buf_lock(flat).unwrap();
        assert_eq!(cur, 7);
        assert_eq!(std::slice::from_raw_parts(pf, 7), &[1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(buf_unlock(flat), S_OK);

        assert_eq!(rem_by_idx(sample, 0), S_OK);
        assert_eq!(get_cnt(sample, &mut cnt), S_OK);
        assert_eq!(cnt, 0);
        assert_eq!(add_buf(sample, flat), S_OK);
        assert_eq!(rem_all(sample), S_OK);
        assert_eq!(get_cnt(sample, &mut cnt), S_OK);
        assert_eq!(cnt, 0);

        assert_eq!(com_call_release(flat), 0);
        assert_eq!(com_call_release(sample), 0);
    }
}

#[test]
fn dxgi_device_manager_and_surface_buffer() {
    unsafe {
        // Create a real D3D11 device + Texture2D (skipped if no Metal device).
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let mut d3d11_dev: *mut c_void = std::ptr::null_mut();
        let hr = crate::d3d11::D3D11CreateDevice(
            std::ptr::null_mut(),
            1, // D3D_DRIVER_TYPE_HARDWARE
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            7,
            &mut d3d11_dev,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(hr, S_OK);

        // IMFDXGIDeviceManager lifecycle
        let mut token = 0u32;
        let mut mgr: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateDXGIDeviceManager(&mut token, &mut mgr), S_OK);
        assert_ne!(token, 0);

        let close_h: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT = vslot(mgr, 3);
        let get_svc: unsafe extern "win64" fn(
            *mut c_void,
            HANDLE,
            *const Guid,
            *mut *mut c_void,
        ) -> HRESULT = vslot(mgr, 4);
        let lock_dev: unsafe extern "win64" fn(
            *mut c_void,
            HANDLE,
            *const Guid,
            *mut *mut c_void,
            BOOL,
        ) -> HRESULT = vslot(mgr, 5);
        let open_h: unsafe extern "win64" fn(*mut c_void, *mut HANDLE) -> HRESULT = vslot(mgr, 6);
        let reset_dev: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) -> HRESULT =
            vslot(mgr, 7);
        let test_dev: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT = vslot(mgr, 8);
        let unlock_dev: unsafe extern "win64" fn(*mut c_void, HANDLE, BOOL) -> HRESULT =
            vslot(mgr, 9);

        let mut h1: HANDLE = std::ptr::null_mut();
        assert_eq!(open_h(mgr, &mut h1), MF_E_DXGI_DEVICE_NOT_INITIALIZED);
        assert_eq!(reset_dev(mgr, d3d11_dev, token ^ 0xFF), E_INVALIDARG);
        assert_eq!(reset_dev(mgr, d3d11_dev, token), S_OK);
        assert_eq!(open_h(mgr, &mut h1), S_OK);
        assert_eq!(test_dev(mgr, h1), S_OK);

        let mut svc: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_svc(mgr, h1, &IID_IUnknown, &mut svc), S_OK);
        assert!(!svc.is_null());
        com_call_release(svc);

        let mut locked_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(lock_dev(mgr, h1, &IID_IUnknown, &mut locked_dev, FALSE), S_OK);
        assert!(!locked_dev.is_null());

        // Second handle cannot non-blocking lock while h1 holds it.
        let mut h2: HANDLE = std::ptr::null_mut();
        assert_eq!(open_h(mgr, &mut h2), S_OK);
        let mut locked2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            lock_dev(mgr, h2, &IID_IUnknown, &mut locked2, FALSE),
            MF_E_DXGI_VIDEO_DEVICE_LOCKED
        );

        assert_eq!(unlock_dev(mgr, h1, FALSE), S_OK);
        assert_eq!(com_call_release(locked_dev), 2); // d3d11_dev + mgr

        // ResetDevice invalidates existing handles.
        assert_eq!(reset_dev(mgr, d3d11_dev, token), S_OK);
        assert_eq!(test_dev(mgr, h1), MF_E_DXGI_NEW_VIDEO_DEVICE);
        assert_eq!(close_h(mgr, h1), S_OK);
        assert_eq!(close_h(mgr, h2), S_OK);
        assert_eq!(close_h(mgr, h1), E_HANDLE);

        // Create a real 4x4 RGBA8 D3D11 Texture2D and wrap with MFCreateDXGISurfaceBuffer.
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void,
            *const D3D11_TEXTURE2D_DESC,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT = vslot(d3d11_dev, 5);
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28, // DXGI_FORMAT_R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: 0,
            BindFlags: 8, // SHADER_RESOURCE
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d(d3d11_dev, &tex_desc, std::ptr::null(), &mut tex), S_OK);

        let mut mf_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            MFCreateDXGISurfaceBuffer(&IID_ID3D11Texture2D, tex, 0, FALSE, &mut mf_buf),
            S_OK
        );

        let mut dxgi_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(mf_buf, &IID_IMFDXGIBuffer, &mut dxgi_buf), S_OK);

        let get_res: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(dxgi_buf, 3);
        let get_sub: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
            vslot(dxgi_buf, 4);
        let get_unk: unsafe extern "win64" fn(
            *mut c_void,
            *const Guid,
            *const Guid,
            *mut *mut c_void,
        ) -> HRESULT = vslot(dxgi_buf, 5);
        let set_unk: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut c_void) -> HRESULT =
            vslot(dxgi_buf, 6);

        let mut got_surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_res(dxgi_buf, &IID_IDXGISurface, &mut got_surf), S_OK);
        assert!(!got_surf.is_null());
        com_call_release(got_surf);

        let mut sub_idx = 99u32;
        assert_eq!(get_sub(dxgi_buf, &mut sub_idx), S_OK);
        assert_eq!(sub_idx, 0);

        let uk = guid("22222222-3333-4444-5555-666666666666");
        assert_eq!(set_unk(dxgi_buf, &uk, mgr), S_OK);
        let mut got_mgr: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_unk(dxgi_buf, &uk, &IID_IMFDXGIDeviceManager, &mut got_mgr), S_OK);
        assert_eq!(got_mgr, mgr);
        com_call_release(got_mgr);

        // Lock2D through real IDXGISurface::Map/Unmap
        let mut buf2d: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(mf_buf, &IID_IMF2DBuffer, &mut buf2d), S_OK);
        let lock2d: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT =
            vslot(buf2d, 3);
        let unlock2d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf2d, 4);
        let mut scan0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        assert_eq!(lock2d(buf2d, &mut scan0, &mut pitch), S_OK);
        assert!(!scan0.is_null());
        assert!(pitch >= 16);
        *scan0 = 0xAB;
        assert_eq!(unlock2d(buf2d), S_OK);

        com_call_release(buf2d);
        com_call_release(dxgi_buf);
        com_call_release(mf_buf);
        com_call_release(tex);
        com_call_release(mgr);
        com_call_release(d3d11_dev);
    }
}

#[repr(C)]
struct TestAsyncCallback {
    vtbl: *const usize,
    refs: std::sync::atomic::AtomicU32,
    preferred_queue: u32,
    calls: std::sync::Arc<(std::sync::Mutex<Vec<(usize, usize)>>, std::sync::Condvar)>,
}

unsafe extern "win64" fn test_cb_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return crate::types::E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let g = crate::com::read_guid(riid).unwrap();
    if g == IID_IUnknown || g == IID_IMFAsyncCallback {
        let cb = &*(this as *const TestAsyncCallback);
        cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    crate::types::E_NOINTERFACE
}

unsafe extern "win64" fn test_cb_add_ref(this: usize) -> u32 {
    let cb = &*(this as *const TestAsyncCallback);
    cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

unsafe extern "win64" fn test_cb_release(this: usize) -> u32 {
    let cb = &*(this as *const TestAsyncCallback);
    let prev = cb.refs.fetch_sub(1, std::sync::atomic::Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        drop(Box::from_raw(this as *mut TestAsyncCallback));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn test_cb_get_params(
    this: usize,
    pflags: *mut u32,
    pqueue: *mut u32,
) -> HRESULT {
    let cb = &*(this as *const TestAsyncCallback);
    if cb.preferred_queue == 0 {
        return crate::types::E_NOTIMPL;
    }
    if !pflags.is_null() {
        std::ptr::write_unaligned(pflags, 0);
    }
    if !pqueue.is_null() {
        std::ptr::write_unaligned(pqueue, cb.preferred_queue);
    }
    S_OK
}

unsafe extern "win64" fn test_cb_invoke(this: usize, p_async_result: *mut c_void) -> HRESULT {
    let cb = &*(this as *const TestAsyncCallback);
    // AddRef p_async_result so the test thread can safely call EndGetEvent / GetStatus on it.
    crate::com::com_call_add_ref(p_async_result);
    let get_state_no_ref: unsafe extern "win64" fn(*mut c_void) -> *mut c_void =
        vslot(p_async_result, 7);
    let st = get_state_no_ref(p_async_result) as usize;
    let (m, cv) = &*cb.calls;
    m.lock().unwrap().push((p_async_result as usize, st));
    cv.notify_all();
    S_OK
}

fn make_test_callback(
    preferred_queue: u32,
) -> (
    *mut c_void,
    std::sync::Arc<(std::sync::Mutex<Vec<(usize, usize)>>, std::sync::Condvar)>,
) {
    static VTBL: std::sync::OnceLock<[usize; 5]> = std::sync::OnceLock::new();
    let vtbl = VTBL.get_or_init(|| {
        crate::com::register_vtable([
            test_cb_qi as *const () as usize,
            test_cb_add_ref as *const () as usize,
            test_cb_release as *const () as usize,
            test_cb_get_params as *const () as usize,
            test_cb_invoke as *const () as usize,
        ])
    });
    let calls = std::sync::Arc::new((std::sync::Mutex::new(Vec::new()), std::sync::Condvar::new()));
    let obj = Box::new(TestAsyncCallback {
        vtbl: vtbl.as_ptr(),
        refs: std::sync::atomic::AtomicU32::new(1),
        preferred_queue,
        calls: std::sync::Arc::clone(&calls),
    });
    (Box::into_raw(obj) as *mut c_void, calls)
}

#[test]
fn media_event_and_event_queue_sync_async_and_shutdown() {
    unsafe {
        assert!(crate::lookup("mfplat.dll", "MFCreateMediaEvent").is_some());
        assert!(crate::lookup("mfplat.dll", "MFCreateEventQueue").is_some());
        assert!(crate::lookup("mfplat.dll", "MFPutWorkItem").is_some());

        // 1. MFCreateMediaEvent with PROPVARIANT UI4 value + IMFAttributes.
        let ext = guid("11112222-3333-4444-5555-666677778888");
        let mut pv_in = [0u8; 24];
        std::ptr::write_unaligned(pv_in.as_mut_ptr() as *mut u16, 19u16); // VT_UI4
        std::ptr::write_unaligned(pv_in.as_mut_ptr().add(8) as *mut u32, 0x1234_5678);

        let mut ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaEvent(101, &ext, S_OK, pv_in.as_ptr(), &mut ev), S_OK);
        assert!(!ev.is_null());

        let get_type: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(ev, 33);
        let get_ext: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT = vslot(ev, 34);
        let get_status: unsafe extern "win64" fn(*mut c_void, *mut HRESULT) -> HRESULT = vslot(ev, 35);
        let get_val: unsafe extern "win64" fn(*mut c_void, *mut u8) -> HRESULT = vslot(ev, 36);

        let mut met = 0u32;
        let mut got_ext = Guid::default();
        let mut got_hr = -1i32;
        let mut pv_out = [0u8; 24];
        assert_eq!(get_type(ev, &mut met), S_OK);
        assert_eq!(get_ext(ev, &mut got_ext), S_OK);
        assert_eq!(get_status(ev, &mut got_hr), S_OK);
        assert_eq!(get_val(ev, pv_out.as_mut_ptr()), S_OK);
        assert_eq!(met, 101);
        assert_eq!(got_ext, ext);
        assert_eq!(got_hr, S_OK);
        assert_eq!(std::ptr::read_unaligned(pv_out.as_ptr() as *const u16), 19);
        assert_eq!(std::ptr::read_unaligned(pv_out.as_ptr().add(8) as *const u32), 0x1234_5678);
        clear_propvariant_local(pv_out.as_mut_ptr());

        // 2. MFCreateEventQueue: NO_WAIT empty -> MF_E_NO_EVENTS_AVAILABLE; QueueEvent -> FIFO GetEvent.
        let mut q: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut q), S_OK);
        let get_ev: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(q, 3);
        let begin_ev: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT = vslot(q, 4);
        let end_ev: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT = vslot(q, 5);
        let queue_ev: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(q, 6);
        let queue_var: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, HRESULT, *const u8) -> HRESULT = vslot(q, 7);
        let queue_unk: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, HRESULT, *mut c_void) -> HRESULT = vslot(q, 8);
        let shutdown: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(q, 9);

        let mut popped: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_ev(q, MF_EVENT_FLAG_NO_WAIT, &mut popped), MF_E_NO_EVENTS_AVAILABLE);
        assert_eq!(queue_ev(q, ev), S_OK);
        assert_eq!(get_ev(q, MF_EVENT_FLAG_NO_WAIT, &mut popped), S_OK);
        assert_eq!(popped, ev);
        com_call_release(popped);
        com_call_release(ev);

        // 3. Async BeginGetEvent -> second subscriber rejected with MF_E_MULTIPLE_SUBSCRIBERS ->
        //    QueueEventParamUnk wakes subscriber on work queue -> EndGetEvent retrieves event & IUnknown value.
        let mut state_obj: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut state_obj, 2), S_OK);
        let (cb, calls) = make_test_callback(0);
        assert_eq!(begin_ev(q, cb, state_obj), S_OK);
        assert_eq!(begin_ev(q, cb, std::ptr::null_mut()), MF_E_MULTIPLE_SUBSCRIBERS);

        let mut payload: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut payload, 1), S_OK);
        assert_eq!(queue_unk(q, 202, &ext, S_OK, payload), S_OK);

        let (ar_ptr, got_state) = {
            let (m, cv) = &*calls;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for BeginGetEvent callback");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.remove(0)
        };
        assert_eq!(got_state, state_obj as usize);

        // Subscription must remain active AFTER callback dispatch until EndGetEvent runs:
        // both GetEvent and another BeginGetEvent must return MF_E_MULTIPLE_SUBSCRIBERS.
        assert_eq!(queue_var(q, 203, &ext, S_OK, std::ptr::null()), S_OK);
        let mut competing: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            get_ev(q, MF_EVENT_FLAG_NO_WAIT, &mut competing),
            MF_E_MULTIPLE_SUBSCRIBERS
        );
        assert_eq!(
            begin_ev(q, cb, std::ptr::null_mut()),
            MF_E_MULTIPLE_SUBSCRIBERS
        );

        let mut async_ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(end_ev(q, ar_ptr as *mut c_void, &mut async_ev), S_OK);
        assert!(!async_ev.is_null());
        let get_type2: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(async_ev, 33);
        let get_val2: unsafe extern "win64" fn(*mut c_void, *mut u8) -> HRESULT = vslot(async_ev, 36);
        let mut met2 = 0u32;
        assert_eq!(get_type2(async_ev, &mut met2), S_OK);
        assert_eq!(met2, 202);
        let mut pv_unk = [0u8; 24];
        assert_eq!(get_val2(async_ev, pv_unk.as_mut_ptr()), S_OK);
        assert_eq!(std::ptr::read_unaligned(pv_unk.as_ptr() as *const u16), 13); // VT_UNKNOWN
        assert_eq!(std::ptr::read_unaligned(pv_unk.as_ptr().add(8) as *const usize), payload as usize);
        crate::misc::ole32::PropVariantClear(pv_unk.as_mut_ptr());
        com_call_release(async_ev);
        com_call_release(ar_ptr as *mut c_void);

        // Once EndGetEvent completes, the next queued event (203) can be fetched normally,
        // and the immediate-event BeginGetEvent path also keeps the subscription active
        // until its own EndGetEvent runs.
        assert_eq!(begin_ev(q, cb, std::ptr::null_mut()), S_OK);
        let (imm_ar, _) = {
            let (m, cv) = &*calls;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for immediate-event callback");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.remove(0)
        };
        assert_eq!(
            get_ev(q, MF_EVENT_FLAG_NO_WAIT, &mut competing),
            MF_E_MULTIPLE_SUBSCRIBERS
        );
        assert_eq!(
            begin_ev(q, cb, std::ptr::null_mut()),
            MF_E_MULTIPLE_SUBSCRIBERS
        );
        let mut imm_ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(end_ev(q, imm_ar as *mut c_void, &mut imm_ev), S_OK);
        assert!(!imm_ev.is_null());
        com_call_release(imm_ev);
        com_call_release(imm_ar as *mut c_void);

        // 4. Delayed EndGetEvent after Shutdown must fail with MF_E_SHUTDOWN even when the
        //    event had already been dispatched to a work queue before Shutdown ran.
        let mut q_delayed: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut q_delayed), S_OK);
        let begin_d: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT = vslot(q_delayed, 4);
        let end_d: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT = vslot(q_delayed, 5);
        let qvar_d: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, HRESULT, *const u8) -> HRESULT = vslot(q_delayed, 7);
        let sd_d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(q_delayed, 9);
        assert_eq!(qvar_d(q_delayed, 250, &ext, S_OK, std::ptr::null()), S_OK);
        assert_eq!(begin_d(q_delayed, cb, std::ptr::null_mut()), S_OK);
        let (pre_sd_ar, _) = {
            let (m, cv) = &*calls;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for pre-shutdown dispatched event");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.remove(0)
        };
        assert_eq!(sd_d(q_delayed), S_OK);
        let mut delayed_ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(end_d(q_delayed, pre_sd_ar as *mut c_void, &mut delayed_ev), MF_E_SHUTDOWN);
        assert!(delayed_ev.is_null());
        com_call_release(pre_sd_ar as *mut c_void);
        com_call_release(q_delayed);

        // 5. Pending BeginGetEvent during Shutdown wakes subscriber with MF_E_SHUTDOWN.
        assert_eq!(begin_ev(q, cb, std::ptr::null_mut()), S_OK);
        assert_eq!(shutdown(q), S_OK);
        assert_eq!(queue_var(q, 303, &ext, S_OK, std::ptr::null()), MF_E_SHUTDOWN);

        let (sd_ar, _) = {
            let (m, cv) = &*calls;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for Shutdown callback");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.remove(0)
        };
        let mut after_sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(end_ev(q, sd_ar as *mut c_void, &mut after_sd), MF_E_SHUTDOWN);
        assert!(after_sd.is_null());
        com_call_release(sd_ar as *mut c_void);

        com_call_release(payload);
        com_call_release(state_obj);
        com_call_release(cb);
        com_call_release(q);

        // 6. When work-queue dispatch fails during QueueEvent for a pending BeginGetEvent
        //    subscriber, the pending request is restored rather than dropped.
        let mut q2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut q2), S_OK);
        let begin_ev2: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT = vslot(q2, 4);
        let queue_var2: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, HRESULT, *const u8) -> HRESULT = vslot(q2, 7);
        let shutdown2: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(q2, 9);

        let mut tmp_wq = 0u32;
        assert_eq!(MFAllocateWorkQueue(&mut tmp_wq), S_OK);
        let (cb_fail, _) = make_test_callback(tmp_wq);
        assert_eq!(begin_ev2(q2, cb_fail, std::ptr::null_mut()), S_OK);
        // Close the callback's custom work queue so dispatch fails with MF_E_INVALID_WORKQUEUE.
        assert_eq!(MFUnlockWorkQueue(tmp_wq), S_OK);
        assert_eq!(
            queue_var2(q2, 404, &ext, S_OK, std::ptr::null()),
            MF_E_INVALID_WORKQUEUE
        );
        // Original pending subscriber must still be preserved (second BeginGetEvent -> MF_E_MULTIPLE_SUBSCRIBERS).
        assert_eq!(begin_ev2(q2, cb_fail, std::ptr::null_mut()), MF_E_MULTIPLE_SUBSCRIBERS);
        assert_eq!(shutdown2(q2), S_OK);
        com_call_release(cb_fail);
        com_call_release(q2);

        // 7. Concurrent QueueEvent while a first producer's dispatch fails must wait for
        //    the rollback and deliver its event to the restored subscriber rather than stranding it.
        let mut q3: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut q3), S_OK);
        let begin_ev3: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT = vslot(q3, 4);
        let end_ev3: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT = vslot(q3, 5);
        let (cb3, calls3) = make_test_callback(0);
        assert_eq!(begin_ev3(q3, cb3, std::ptr::null_mut()), S_OK);

        let mut ev_fail: *mut c_void = std::ptr::null_mut();
        let mut ev_ok: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaEvent(554, &ext, S_OK, std::ptr::null(), &mut ev_fail), S_OK);
        assert_eq!(MFCreateMediaEvent(555, &ext, S_OK, std::ptr::null(), &mut ev_ok), S_OK);

        let (hr_p1, hr_p2) = events::test_concurrent_queue_event_during_failed_dispatch(
            q3 as usize,
            ev_fail as usize,
            ev_ok as usize,
        );
        assert_eq!(hr_p1, crate::types::E_FAIL);
        assert_eq!(hr_p2, S_OK);

        let (ar3, _) = {
            let (m, cv) = &*calls3;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for concurrent producer event after failed dispatch");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.remove(0)
        };
        let mut delivered_ev: *mut c_void = std::ptr::null_mut();
        assert_eq!(end_ev3(q3, ar3 as *mut c_void, &mut delivered_ev), S_OK);
        assert_eq!(delivered_ev, ev_ok, "subscriber must receive the concurrent producer's event");
        com_call_release(delivered_ev);
        com_call_release(ar3 as *mut c_void);
        com_call_release(ev_fail);
        com_call_release(ev_ok);
        com_call_release(cb3);
        com_call_release(q3);
    }
}

#[test]
fn work_queue_put_work_item_and_custom_queue() {
    unsafe {
        let mut wq = 0u32;
        assert_eq!(MFAllocateWorkQueue(&mut wq), S_OK);
        assert!(wq >= 0x0001_0001);

        let (cb, calls) = make_test_callback(wq);
        assert_eq!(MFPutWorkItem(0xDEAD_BEEF, cb, std::ptr::null_mut()), MF_E_INVALID_WORKQUEUE);

        let mut st1: *mut c_void = std::ptr::null_mut();
        let mut st2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut st1, 1), S_OK);
        assert_eq!(MFCreateAttributes(&mut st2, 1), S_OK);

        // Two items queued onto serial custom queue must execute in strict FIFO order.
        assert_eq!(MFPutWorkItem(wq, cb, st1), S_OK);
        assert_eq!(MFPutWorkItem(wq, cb, st2), S_OK);

        let results = {
            let (m, cv) = &*calls;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.len() < 2 {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for MFPutWorkItem callbacks");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            std::mem::take(&mut *g)
        };
        assert_eq!(results[0].1, st1 as usize);
        assert_eq!(results[1].1, st2 as usize);
        for (ar, _) in results {
            com_call_release(ar as *mut c_void);
        }

        assert_eq!(MFUnlockWorkQueue(wq), S_OK);
        assert_eq!(MFUnlockWorkQueue(wq), MF_E_INVALID_WORKQUEUE);
        com_call_release(st1);
        com_call_release(st2);
        com_call_release(cb);

        // MFASYNC_CALLBACK_QUEUE_MULTITHREADED must dispatch work concurrently on >1 worker:
        // item 1 blocks on a barrier that only item 2 (queued on the same MULTITHREADED queue)
        // can satisfy — a single-worker queue would deadlock here.
        #[repr(C)]
        struct BarrierCallback {
            vtbl: *const usize,
            refs: std::sync::atomic::AtomicU32,
            barrier: std::sync::Arc<std::sync::Barrier>,
            done: std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>,
        }
        unsafe extern "win64" fn barrier_cb_qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return crate::types::E_POINTER;
            }
            std::ptr::write_unaligned(ppv, std::ptr::null_mut());
            let g = crate::com::read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFAsyncCallback {
                let cb = &*(this as *const BarrierCallback);
                cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn barrier_cb_add_ref(this: usize) -> u32 {
            let cb = &*(this as *const BarrierCallback);
            cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn barrier_cb_release(this: usize) -> u32 {
            let cb = &*(this as *const BarrierCallback);
            let prev = cb.refs.fetch_sub(1, std::sync::atomic::Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
                drop(Box::from_raw(this as *mut BarrierCallback));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn barrier_cb_get_params(
            _this: usize,
            _pflags: *mut u32,
            _pqueue: *mut u32,
        ) -> HRESULT {
            crate::types::E_NOTIMPL
        }
        unsafe extern "win64" fn barrier_cb_invoke(
            this: usize,
            _p_async_result: *mut c_void,
        ) -> HRESULT {
            let cb = &*(this as *const BarrierCallback);
            cb.barrier.wait();
            let (m, cv) = &*cb.done;
            let mut count = m.lock().unwrap();
            *count += 1;
            cv.notify_all();
            S_OK
        }
        static BARRIER_VTBL: std::sync::OnceLock<[usize; 5]> = std::sync::OnceLock::new();
        let bvtbl = BARRIER_VTBL.get_or_init(|| {
            crate::com::register_vtable([
                barrier_cb_qi as *const () as usize,
                barrier_cb_add_ref as *const () as usize,
                barrier_cb_release as *const () as usize,
                barrier_cb_get_params as *const () as usize,
                barrier_cb_invoke as *const () as usize,
            ])
        });
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let done = std::sync::Arc::new((std::sync::Mutex::new(0usize), std::sync::Condvar::new()));
        let bcb = Box::into_raw(Box::new(BarrierCallback {
            vtbl: bvtbl.as_ptr(),
            refs: std::sync::atomic::AtomicU32::new(1),
            barrier,
            done: std::sync::Arc::clone(&done),
        })) as *mut c_void;

        assert_eq!(MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_MULTITHREADED, bcb, std::ptr::null_mut()), S_OK);
        assert_eq!(MFPutWorkItem(MFASYNC_CALLBACK_QUEUE_MULTITHREADED, bcb, std::ptr::null_mut()), S_OK);
        {
            let (m, cv) = &*done;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while *g < 2 {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "MFASYNC_CALLBACK_QUEUE_MULTITHREADED deadlocked instead of running concurrently");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
        }
        com_call_release(bcb);

        // MFInvokeCallback must dispatch asynchronously on the callback's requested work queue
        // rather than reentering synchronously on the caller's thread, and must also accept
        // custom guest MFASYNCRESULT implementations (64-byte public layout).
        let producer_lock = std::sync::Arc::new(std::sync::Mutex::new(false));
        let invoke_done = std::sync::Arc::new((
            std::sync::Mutex::new(Option::<std::thread::ThreadId>::None),
            std::sync::Condvar::new(),
        ));

        #[repr(C)]
        struct LockAwareCallback {
            vtbl: *const usize,
            refs: std::sync::atomic::AtomicU32,
            queue: u32,
            producer_lock: std::sync::Arc<std::sync::Mutex<bool>>,
            invoke_done: std::sync::Arc<(
                std::sync::Mutex<Option<std::thread::ThreadId>>,
                std::sync::Condvar,
            )>,
        }
        unsafe extern "win64" fn la_qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return crate::types::E_POINTER;
            }
            std::ptr::write_unaligned(ppv, std::ptr::null_mut());
            let g = crate::com::read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFAsyncCallback {
                let cb = &*(this as *const LockAwareCallback);
                cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn la_add_ref(this: usize) -> u32 {
            let cb = &*(this as *const LockAwareCallback);
            cb.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn la_release(this: usize) -> u32 {
            let cb = &*(this as *const LockAwareCallback);
            let prev = cb.refs.fetch_sub(1, std::sync::atomic::Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
                drop(Box::from_raw(this as *mut LockAwareCallback));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn la_get_params(
            this: usize,
            pflags: *mut u32,
            pqueue: *mut u32,
        ) -> HRESULT {
            let cb = &*(this as *const LockAwareCallback);
            if !pflags.is_null() {
                std::ptr::write_unaligned(pflags, 0);
            }
            if !pqueue.is_null() {
                std::ptr::write_unaligned(pqueue, cb.queue);
            }
            S_OK
        }
        unsafe extern "win64" fn la_invoke(this: usize, _ar: *mut c_void) -> HRESULT {
            let cb = &*(this as *const LockAwareCallback);
            // Acquiring producer_lock would deadlock if MFInvokeCallback ran synchronously
            // while the producer still holds it!
            let mut flag = cb.producer_lock.lock().unwrap();
            *flag = true;
            drop(flag);
            let (m, cv) = &*cb.invoke_done;
            *m.lock().unwrap() = Some(std::thread::current().id());
            cv.notify_all();
            S_OK
        }
        static LA_VTBL: std::sync::OnceLock<[usize; 5]> = std::sync::OnceLock::new();
        let la_vtbl = LA_VTBL.get_or_init(|| {
            crate::com::register_vtable([
                la_qi as *const () as usize,
                la_add_ref as *const () as usize,
                la_release as *const () as usize,
                la_get_params as *const () as usize,
                la_invoke as *const () as usize,
            ])
        });

        let mut custom_q = 0u32;
        assert_eq!(MFAllocateWorkQueue(&mut custom_q), S_OK);
        let la_cb = Box::into_raw(Box::new(LockAwareCallback {
            vtbl: la_vtbl.as_ptr(),
            refs: std::sync::atomic::AtomicU32::new(1),
            queue: custom_q,
            producer_lock: std::sync::Arc::clone(&producer_lock),
            invoke_done: std::sync::Arc::clone(&invoke_done),
        })) as *mut c_void;

        // Custom foreign MFASYNCRESULT (not allocated by MFCreateAsyncResult) using the
        // documented 64-byte public layout + custom vtable + completion hEvent.
        #[repr(C)]
        struct CustomGuestAsyncResult {
            vtbl: *const usize,
            overlapped: [u8; 32],
            p_callback: usize,
            hr_status_result: HRESULT,
            dw_bytes_transferred: u32,
            h_event: usize,
            refs: std::sync::atomic::AtomicU32,
        }
        unsafe extern "win64" fn custom_ar_qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            if ppv.is_null() {
                return crate::types::E_POINTER;
            }
            std::ptr::write_unaligned(ppv, std::ptr::null_mut());
            let g = crate::com::read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFAsyncResult {
                let ar = &*(this as *const CustomGuestAsyncResult);
                ar.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            crate::types::E_NOINTERFACE
        }
        unsafe extern "win64" fn custom_ar_add_ref(this: usize) -> u32 {
            let ar = &*(this as *const CustomGuestAsyncResult);
            ar.refs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn custom_ar_release(this: usize) -> u32 {
            let ar = &*(this as *const CustomGuestAsyncResult);
            let prev = ar.refs.fetch_sub(1, std::sync::atomic::Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
                drop(Box::from_raw(this as *mut CustomGuestAsyncResult));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn custom_ar_get_state(_this: usize, out: *mut *mut c_void) -> HRESULT {
            if !out.is_null() {
                std::ptr::write_unaligned(out, std::ptr::null_mut());
            }
            crate::types::E_POINTER
        }
        unsafe extern "win64" fn custom_ar_get_status(this: usize) -> HRESULT {
            (&*(this as *const CustomGuestAsyncResult)).hr_status_result
        }
        unsafe extern "win64" fn custom_ar_set_status(this: usize, hr: HRESULT) -> HRESULT {
            (*(this as *mut CustomGuestAsyncResult)).hr_status_result = hr;
            S_OK
        }
        unsafe extern "win64" fn custom_ar_get_obj(_this: usize, out: *mut *mut c_void) -> HRESULT {
            if !out.is_null() {
                std::ptr::write_unaligned(out, std::ptr::null_mut());
            }
            crate::types::E_POINTER
        }
        unsafe extern "win64" fn custom_ar_get_state_no_ref(_this: usize) -> *mut c_void {
            std::ptr::null_mut()
        }
        static CUSTOM_AR_VTBL: std::sync::OnceLock<[usize; 8]> = std::sync::OnceLock::new();
        let car_vtbl = CUSTOM_AR_VTBL.get_or_init(|| {
            crate::com::register_vtable([
                custom_ar_qi as *const () as usize,
                custom_ar_add_ref as *const () as usize,
                custom_ar_release as *const () as usize,
                custom_ar_get_state as *const () as usize,
                custom_ar_get_status as *const () as usize,
                custom_ar_set_status as *const () as usize,
                custom_ar_get_obj as *const () as usize,
                custom_ar_get_state_no_ref as *const () as usize,
            ])
        });

        let ev_handle = crate::kernel32::threads::CreateEventW(
            std::ptr::null_mut(),
            TRUE,
            FALSE,
            std::ptr::null(),
        );
        assert!(!ev_handle.is_null());
        let custom_ar = Box::into_raw(Box::new(CustomGuestAsyncResult {
            vtbl: car_vtbl.as_ptr(),
            overlapped: [0u8; 32],
            p_callback: la_cb as usize,
            hr_status_result: S_OK,
            dw_bytes_transferred: 0,
            h_event: ev_handle as usize,
            refs: std::sync::atomic::AtomicU32::new(1),
        })) as *mut c_void;

        // Hold producer_lock across MFInvokeCallback: succeeds only because dispatch is async.
        {
            let _guard = producer_lock.lock().unwrap();
            assert_eq!(MFInvokeCallback(custom_ar), S_OK);
        }
        let caller_tid = std::thread::current().id();
        let worker_tid = {
            let (m, cv) = &*invoke_done;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_none() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for MFInvokeCallback on custom MFASYNCRESULT");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            g.take().unwrap()
        };
        assert_ne!(worker_tid, caller_tid, "MFInvokeCallback must run on a work-queue thread");
        assert_eq!(*producer_lock.lock().unwrap(), true);
        // Completion hEvent on custom MFASYNCRESULT must also be signaled.
        assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev_handle, 5000), 0);

        assert_eq!(crate::kernel32::threads::CloseHandle(ev_handle), TRUE);
        assert_eq!(MFUnlockWorkQueue(custom_q), S_OK);
        com_call_release(custom_ar);
        com_call_release(la_cb);

        // Concurrent initial-worker spawn failure must never accept a second item with zero
        // live workers: t2 waits for t1's spawn result, then either creates a worker and
        // delivers cb2 (t2_succeeds=true) or fails honestly leaving 0 items stranded.
        let (cb_fail1, calls_fail1) = make_test_callback(0);
        let (cb_ok2, calls_ok2) = make_test_callback(0);
        let (hr1, hr2, _) = async_work::test_concurrent_initial_spawn_failure(
            cb_fail1 as usize,
            cb_ok2 as usize,
            true,
        );
        assert_eq!(hr1, crate::types::E_FAIL);
        assert_eq!(hr2, S_OK);
        {
            let (m, cv) = &*calls_ok2;
            let mut g = m.lock().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.is_empty() {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "t2 callback never executed after t1 initial spawn failed");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            let (ar, _) = g.remove(0);
            com_call_release(ar as *mut c_void);
        }
        assert!(calls_fail1.0.lock().unwrap().is_empty());

        let (hr1_both, hr2_both, stranded) = async_work::test_concurrent_initial_spawn_failure(
            cb_fail1 as usize,
            cb_ok2 as usize,
            false,
        );
        assert_eq!(hr1_both, crate::types::E_FAIL);
        assert_eq!(hr2_both, crate::types::E_FAIL);
        assert_eq!(stranded, 0, "failed initial spawns must leave zero stranded items");

        com_call_release(cb_fail1);
        com_call_release(cb_ok2);
    }
}

#[test]
fn stream_and_presentation_descriptors_media_type_handler_and_clone() {
    unsafe {
        assert!(crate::lookup("mfplat.dll", "MFCreateStreamDescriptor").is_some());
        assert!(crate::lookup("mfplat.dll", "MFCreatePresentationDescriptor").is_some());

        let video_major = guid("73646976-0000-0010-8000-00aa00389b71"); // MFMediaType_Video
        let mut mt0: *mut c_void = std::ptr::null_mut();
        let mut mt1: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt0), S_OK);
        assert_eq!(MFCreateMediaType(&mut mt1), S_OK);

        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt0, 24);
        let set_u64: unsafe extern "win64" fn(*mut c_void, *const Guid, u64) -> HRESULT =
            vslot(mt0, 22);
        let mf_mt_frame_size = guid("1652c33d-d6b2-4012-b834-72030849a37d");
        let size_1080p = (1920u64 << 32) | 1080u64;
        assert_eq!(set_guid(mt0, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        assert_eq!(set_guid(mt0, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12), S_OK);
        assert_eq!(set_u64(mt0, &mf_mt_frame_size, size_1080p), S_OK);
        assert_eq!(set_guid(mt1, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        assert_eq!(set_guid(mt1, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12), S_OK);
        assert_eq!(set_u64(mt1, &mf_mt_frame_size, size_1080p), S_OK);

        let types = [mt0];
        let mut sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateStreamDescriptor(7, 1, types.as_ptr(), &mut sd), S_OK);

        let get_id: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sd, 33);
        let get_mth: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(sd, 34);
        let mut sid = 0u32;
        assert_eq!(get_id(sd, &mut sid), S_OK);
        assert_eq!(sid, 7);

        let mut mth: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_mth(sd, &mut mth), S_OK);
        let is_sup: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT = vslot(mth, 3);
        let get_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(mth, 4);
        let get_by_idx: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = vslot(mth, 5);
        let set_cur: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(mth, 6);
        let get_cur: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(mth, 7);
        let get_maj: unsafe extern "win64" fn(*mut c_void, *mut Guid) -> HRESULT = vslot(mth, 8);

        let mut cnt = 0u32;
        assert_eq!(get_cnt(mth, &mut cnt), S_OK);
        assert_eq!(cnt, 1);
        let mut cur: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_cur(mth, &mut cur), MF_E_NOT_INITIALIZED);
        assert_eq!(is_sup(mth, mt1, std::ptr::null_mut()), S_OK);
        assert_eq!(set_cur(mth, mt1), S_OK);
        assert_eq!(get_cur(mth, &mut cur), S_OK);
        assert_eq!(cur, mt1);
        com_call_release(cur);

        // Unsupported media type (audio on a video stream) must be rejected by SetCurrentMediaType
        // without clobbering the previously active current media type.
        let audio_major = guid("73647561-0000-0010-8000-00aa00389b71"); // MFMediaType_Audio
        let pcm_sub = guid("00000001-0000-0010-8000-00aa00389b71"); // MFAudioFormat_PCM
        let mut mt_audio: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_audio), S_OK);
        assert_eq!(set_guid(mt_audio, &MF_MT_MAJOR_TYPE, &audio_major), S_OK);
        assert_eq!(set_guid(mt_audio, &MF_MT_SUBTYPE, &pcm_sub), S_OK);
        assert_eq!(set_cur(mth, mt_audio), MF_E_INVALIDMEDIATYPE);
        assert_eq!(get_cur(mth, &mut cur), S_OK);
        assert_eq!(cur, mt1, "failed SetCurrentMediaType must preserve previous current type");
        com_call_release(cur);
        com_call_release(mt_audio);

        // Same major+subtype (video NV12) but mismatched format data (640x480 vs advertised 1920x1080)
        // must also be rejected and return the closest matching advertised type via ppMediaType.
        let mut mt_480p: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_480p), S_OK);
        assert_eq!(set_guid(mt_480p, &MF_MT_MAJOR_TYPE, &video_major), S_OK);
        assert_eq!(set_guid(mt_480p, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12), S_OK);
        assert_eq!(set_u64(mt_480p, &mf_mt_frame_size, (640u64 << 32) | 480u64), S_OK);
        let mut closest: *mut c_void = std::ptr::null_mut();
        assert_eq!(is_sup(mth, mt_480p, &mut closest), MF_E_INVALIDMEDIATYPE);
        assert_eq!(closest, mt0, "IsMediaTypeSupported must report closest advertised NV12 format");
        com_call_release(closest);
        assert_eq!(set_cur(mth, mt_480p), MF_E_INVALIDMEDIATYPE);
        com_call_release(mt_480p);
        let mut maj = Guid::default();
        assert_eq!(get_maj(mth, &mut maj), S_OK);
        assert_eq!(maj, video_major);
        let mut out_mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_by_idx(mth, 0, &mut out_mt), S_OK);
        assert_eq!(out_mt, mt0);
        com_call_release(out_mt);
        assert_eq!(get_by_idx(mth, 1, &mut out_mt), MF_E_NO_MORE_TYPES);

        // IMFPresentationDescriptor: streams start deselected; SelectStream / Clone preserve state & attributes.
        let sds = [sd];
        let mut pd: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreatePresentationDescriptor(1, sds.as_ptr(), &mut pd), S_OK);

        let pd_cnt: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(pd, 33);
        let pd_get: unsafe extern "win64" fn(*mut c_void, u32, *mut BOOL, *mut *mut c_void) -> HRESULT = vslot(pd, 34);
        let pd_sel: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(pd, 35);
        let pd_desel: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(pd, 36);
        let pd_clone: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(pd, 37);
        let pd_set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT = vslot(pd, 21);
        let pd_get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT = vslot(pd, 7);

        let tag_key = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
        assert_eq!(pd_set_u32(pd, &tag_key, 42), S_OK);
        let mut n_sd = 0u32;
        assert_eq!(pd_cnt(pd, &mut n_sd), S_OK);
        assert_eq!(n_sd, 1);

        let mut selected: BOOL = TRUE;
        let mut got_sd: *mut c_void = std::ptr::null_mut();
        assert_eq!(pd_get(pd, 0, &mut selected, &mut got_sd), S_OK);
        assert_eq!(selected, FALSE);
        assert_eq!(got_sd, sd);
        com_call_release(got_sd);

        assert_eq!(pd_sel(pd, 0), S_OK);
        assert_eq!(pd_sel(pd, 1), E_INVALIDARG);

        let mut pd2: *mut c_void = std::ptr::null_mut();
        assert_eq!(pd_clone(pd, &mut pd2), S_OK);
        // Deselecting on original must not alter the clone.
        assert_eq!(pd_desel(pd, 0), S_OK);
        assert_eq!(pd_get(pd2, 0, &mut selected, &mut got_sd), S_OK);
        assert_eq!(selected, TRUE);
        com_call_release(got_sd);
        let mut tag_val = 0u32;
        assert_eq!(pd_get_u32(pd2, &tag_key, &mut tag_val), S_OK);
        assert_eq!(tag_val, 42);

        com_call_release(pd2);
        com_call_release(pd);
        com_call_release(mth);
        com_call_release(sd);
        com_call_release(mt1);
        com_call_release(mt0);
    }
}

#[test]
fn mft_enum_ex_empty_and_registered_activate() {
    unsafe {
        assert!(crate::lookup("mfplat.dll", "MFTEnumEx").is_some());

        let cat = guid("d6c02d4b-6833-45b4-971a-05a4b04bab91"); // MFT_CATEGORY_VIDEO_DECODER
        let mut arr: *mut *mut c_void = 0x1234usize as *mut *mut c_void;
        let mut count = 99u32;
        assert_eq!(
            MFTEnumEx(
                &cat,
                mft_enum::MFT_ENUM_FLAG_SYNCMFT,
                std::ptr::null(),
                std::ptr::null(),
                &mut arr,
                &mut count,
            ),
            S_OK
        );
        assert!(arr.is_null());
        assert_eq!(count, 0);

        // Register a temporary MFT and verify category/type filtering, attributes, and activation.
        let test_clsid = guid("99998888-7777-6666-5555-444433332222");
        let video_major = guid("73646976-0000-0010-8000-00aa00389b71");
        let h264_sub = guid("34363248-0000-0010-8000-00aa00389b71");
        let in_info = mft_enum::MftRegisterTypeInfo {
            guid_major_type: video_major,
            guid_subtype: h264_sub,
        };
        let out_info = mft_enum::MftRegisterTypeInfo {
            guid_major_type: video_major,
            guid_subtype: MF_VIDEO_FORMAT_NV12,
        };
        mft_enum::register_test_mft(mft_enum::RegisteredMft {
            clsid: test_clsid,
            category: cat,
            friendly_name: "Test H264 Decoder".to_string(),
            flags: mft_enum::MFT_ENUM_FLAG_SYNCMFT | mft_enum::MFT_ENUM_FLAG_LOCALMFT,
            input_types: vec![in_info],
            output_types: vec![out_info],
            factory: Some(std::sync::Arc::new(|riid, ppv| {
                let mut attrs: *mut c_void = std::ptr::null_mut();
                let hr = MFCreateAttributes(&mut attrs, 1);
                if hr < 0 {
                    return hr;
                }
                let qhr = com_call_qi(attrs, riid, ppv);
                com_call_release(attrs);
                qhr
            })),
        });

        assert_eq!(
            MFTEnumEx(&cat, 0, &in_info, &out_info, &mut arr, &mut count),
            S_OK
        );
        assert_eq!(count, 1);
        assert!(!arr.is_null());
        let act = std::ptr::read_unaligned(arr);
        assert!(!act.is_null());

        let get_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut Guid) -> HRESULT =
            vslot(act, 10);
        let mut got_clsid = Guid::default();
        assert_eq!(get_guid(act, &mft_enum::MFT_TRANSFORM_CLSID_ATTRIBUTE, &mut got_clsid), S_OK);
        assert_eq!(got_clsid, test_clsid);

        let activate: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(act, 33);
        let shutdown_obj: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(act, 34);
        let mut obj1: *mut c_void = std::ptr::null_mut();
        let mut obj2: *mut c_void = std::ptr::null_mut();
        assert_eq!(activate(act, &IID_IMFAttributes, &mut obj1), S_OK);
        assert_eq!(activate(act, &IID_IMFAttributes, &mut obj2), S_OK);
        assert_eq!(obj1, obj2, "repeated ActivateObject must return cached instance");
        assert_eq!(shutdown_obj(act), S_OK);
        com_call_release(obj1);
        com_call_release(obj2);
        com_call_release(act);
        CoTaskMemFree(arr as *mut c_void);

        mft_enum::unregister_test_mft(&test_clsid);
    }
}

#[test]
fn mf_attributes_type_mismatch_optional_len_mediatype_equal_and_sample_conformance() {
    unsafe {
        let mut attrs: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut attrs, 4), S_OK);

        let get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT = vslot(attrs, 7);
        let get_u64: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u64) -> HRESULT = vslot(attrs, 8);
        let get_f64: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut f64) -> HRESULT = vslot(attrs, 9);
        let get_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut Guid) -> HRESULT = vslot(attrs, 10);
        let get_str_len: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT = vslot(attrs, 11);
        let get_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u16, u32, *mut u32) -> HRESULT =
            vslot(attrs, 12);
        let get_alloc_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut u16, *mut u32) -> HRESULT =
            vslot(attrs, 13);
        let get_blob_size: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT = vslot(attrs, 14);
        let get_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u8, u32, *mut u32) -> HRESULT =
            vslot(attrs, 15);
        let get_alloc_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut u8, *mut u32) -> HRESULT =
            vslot(attrs, 16);
        let get_unk: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid, *mut *mut c_void) -> HRESULT =
            vslot(attrs, 17);
        let set_item: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8) -> HRESULT = vslot(attrs, 18);
        let set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT = vslot(attrs, 21);
        let set_str: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u16) -> HRESULT = vslot(attrs, 25);
        let set_blob: unsafe extern "win64" fn(*mut c_void, *const Guid, *const u8, u32) -> HRESULT = vslot(attrs, 26);
        let set_unk: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut c_void) -> HRESULT = vslot(attrs, 27);

        let k1 = guid("10000001-0000-0000-0000-000000000001");
        let k2 = guid("10000002-0000-0000-0000-000000000002");
        let k3 = guid("10000003-0000-0000-0000-000000000003");
        let k_null_unk = guid("10000004-0000-0000-0000-000000000004");

        // 1. Type mismatch on every typed getter returns MF_E_INVALIDTYPE (not MF_E_ATTRIBUTENOTFOUND).
        assert_eq!(set_u32(attrs, &k1, 42), S_OK);
        let mut v64 = 0u64;
        let mut vf64 = 0.0f64;
        let mut vg = Guid::default();
        let mut vlen = 0u32;
        let mut sbuf = [0xFFFFu16; 8];
        let mut bbuf = [0u8; 8];
        let mut alloc_s: *mut u16 = std::ptr::null_mut();
        let mut alloc_b: *mut u8 = std::ptr::null_mut();
        let mut unk_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_u64(attrs, &k1, &mut v64), MF_E_INVALIDTYPE);
        assert_eq!(get_f64(attrs, &k1, &mut vf64), MF_E_INVALIDTYPE);
        assert_eq!(get_guid(attrs, &k1, &mut vg), MF_E_INVALIDTYPE);
        assert_eq!(get_str_len(attrs, &k1, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_str(attrs, &k1, sbuf.as_mut_ptr(), 8, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_alloc_str(attrs, &k1, &mut alloc_s, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_blob_size(attrs, &k1, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_blob(attrs, &k1, bbuf.as_mut_ptr(), 8, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_alloc_blob(attrs, &k1, &mut alloc_b, &mut vlen), MF_E_INVALIDTYPE);
        assert_eq!(get_unk(attrs, &k1, &IID_IUnknown, &mut unk_out), MF_E_INVALIDTYPE);

        // Stored NULL IUnknown returns MF_E_INVALIDTYPE on GetUnknown.
        assert_eq!(set_unk(attrs, &k_null_unk, std::ptr::null_mut()), S_OK);
        assert_eq!(get_unk(attrs, &k_null_unk, &IID_IUnknown, &mut unk_out), MF_E_INVALIDTYPE);

        // Unsupported PROPVARIANT vt returns MF_E_INVALIDTYPE.
        let mut bad_pv = [0u8; 24];
        std::ptr::write_unaligned(bad_pv.as_mut_ptr() as *mut u16, 3u16); // VT_I4
        assert_eq!(set_item(attrs, &k1, bad_pv.as_ptr()), MF_E_INVALIDTYPE);

        // 2. GetString writes NUL at buf[0] on insufficient buffer; GetAllocatedString/Blob accept NULL out_len.
        let ws: Vec<u16> = "ABCDE\0".encode_utf16().collect();
        assert_eq!(set_str(attrs, &k2, ws.as_ptr()), S_OK);
        let mut v32 = 0u32;
        assert_eq!(get_u32(attrs, &k2, &mut v32), MF_E_INVALIDTYPE);
        sbuf[0] = 0x1234;
        assert_eq!(get_str(attrs, &k2, sbuf.as_mut_ptr(), 3, &mut vlen), STRSAFE_E_INSUFFICIENT_BUFFER);
        assert_eq!(sbuf[0], 0);
        assert_eq!(vlen, 5);

        assert_eq!(get_alloc_str(attrs, &k2, &mut alloc_s, std::ptr::null_mut()), S_OK);
        assert!(!alloc_s.is_null());
        CoTaskMemFree(alloc_s as *mut c_void);

        let blob = [1u8, 2, 3, 4];
        assert_eq!(set_blob(attrs, &k3, blob.as_ptr(), blob.len() as u32), S_OK);
        assert_eq!(get_alloc_blob(attrs, &k3, &mut alloc_b, std::ptr::null_mut()), S_OK);
        assert!(!alloc_b.is_null());
        assert_eq!(std::slice::from_raw_parts(alloc_b, 4), &blob);
        CoTaskMemFree(alloc_b as *mut c_void);
        com_call_release(attrs);

        // 3. IMFMediaType::IsEqual: missing MF_MT_MAJOR_TYPE -> E_INVALIDARG; independent EQUAL_* flags.
        let mut mt_a: *mut c_void = std::ptr::null_mut();
        let mut mt_b: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_a), S_OK);
        assert_eq!(MFCreateMediaType(&mut mt_b), S_OK);
        let mt_set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(mt_a, 24);
        let mt_set_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, u32) -> HRESULT = vslot(mt_a, 21);
        let mt_is_equal: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut u32) -> HRESULT =
            vslot(mt_a, 35);

        let mut flags = 0xFFFFu32;
        assert_eq!(mt_is_equal(mt_a, mt_b, &mut flags), E_INVALIDARG);
        assert_eq!(flags, 0);

        let maj_a = guid("20000001-0000-0000-0000-000000000001");
        let maj_b = guid("20000002-0000-0000-0000-000000000002");
        assert_eq!(mt_set_guid(mt_a, &MF_MT_MAJOR_TYPE, &maj_a), S_OK);
        assert_eq!(mt_set_guid(mt_b, &MF_MT_MAJOR_TYPE, &maj_b), S_OK);
        assert_eq!(mt_set_u32(mt_a, &k1, 7), S_OK);
        assert_eq!(mt_set_u32(mt_b, &k1, 7), S_OK);
        // Different major types, but matching (absent) subtypes, format data, and user data.
        assert_eq!(mt_is_equal(mt_a, mt_b, &mut flags), S_FALSE);
        assert_eq!(
            flags,
            MF_MEDIATYPE_EQUAL_FORMAT_TYPES
                | MF_MEDIATYPE_EQUAL_FORMAT_DATA
                | MF_MEDIATYPE_EQUAL_FORMAT_USER_DATA
        );
        com_call_release(mt_b);
        com_call_release(mt_a);

        // 4. IMFSample::ConvertToContiguousBuffer(NULL) succeeds and flattens in place;
        //    IMFSample::CopyToBuffer resets dest current length to 0 on MF_E_BUFFERTOOSMALL.
        let mut sample: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateSample(&mut sample), S_OK);
        let mut b1: *mut c_void = std::ptr::null_mut();
        let mut b2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMemoryBuffer(4, &mut b1), S_OK);
        assert_eq!(MFCreateMemoryBuffer(4, &mut b2), S_OK);
        let buf_lock: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
            vslot(b1, 3);
        let buf_unlock: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(b1, 4);
        let buf_get_len: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(b1, 5);
        let buf_set_len: unsafe extern "win64" fn(*mut c_void, u32) -> HRESULT = vslot(b1, 6);

        let mut p: *mut u8 = std::ptr::null_mut();
        assert_eq!(buf_lock(b1, &mut p, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
        std::ptr::copy_nonoverlapping(b"ABCD".as_ptr(), p, 4);
        assert_eq!(buf_unlock(b1), S_OK);
        assert_eq!(buf_set_len(b1, 4), S_OK);

        assert_eq!(buf_lock(b2, &mut p, std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
        std::ptr::copy_nonoverlapping(b"EFGH".as_ptr(), p, 4);
        assert_eq!(buf_unlock(b2), S_OK);
        assert_eq!(buf_set_len(b2, 4), S_OK);

        let add_buf: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(sample, 42);
        let get_buf_count: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT = vslot(sample, 39);
        let conv_contig: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT = vslot(sample, 41);
        let copy_to_buf: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT = vslot(sample, 46);

        // Empty sample still returns E_UNEXPECTED even with NULL out.
        assert_eq!(conv_contig(sample, std::ptr::null_mut()), E_UNEXPECTED);

        assert_eq!(add_buf(sample, b1), S_OK);
        assert_eq!(add_buf(sample, b2), S_OK);
        com_call_release(b1);
        com_call_release(b2);

        // CopyToBuffer into an undersized destination zeroes dest's current length.
        let mut tiny: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMemoryBuffer(4, &mut tiny), S_OK);
        assert_eq!(buf_set_len(tiny, 3), S_OK);
        assert_eq!(copy_to_buf(sample, tiny), MF_E_BUFFERTOOSMALL);
        let mut tiny_len = 99u32;
        assert_eq!(buf_get_len(tiny, &mut tiny_len), S_OK);
        assert_eq!(tiny_len, 0);
        com_call_release(tiny);

        // ConvertToContiguousBuffer(NULL) flattens [b1, b2] into 1 buffer without leaking a ref.
        assert_eq!(conv_contig(sample, std::ptr::null_mut()), S_OK);
        let mut nbuf = 0u32;
        assert_eq!(get_buf_count(sample, &mut nbuf), S_OK);
        assert_eq!(nbuf, 1);

        let mut merged: *mut c_void = std::ptr::null_mut();
        assert_eq!(conv_contig(sample, &mut merged), S_OK);
        let mut mlen = 0u32;
        assert_eq!(buf_lock(merged, &mut p, std::ptr::null_mut(), &mut mlen), S_OK);
        assert_eq!(mlen, 8);
        assert_eq!(std::slice::from_raw_parts(p, 8), b"ABCDEFGH");
        assert_eq!(buf_unlock(merged), S_OK);
        com_call_release(merged);
        com_call_release(sample);
    }
}

#[test]
fn mfplat_wave_format_ex_extensible_aac_and_roundtrip() {
    use super::format_helpers::*;
    unsafe {
        // 1. Standard 16-bit stereo 48kHz PCM round-trip
        let pcm_in = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: 2,
            n_samples_per_sec: 48_000,
            n_avg_bytes_per_sec: 192_000,
            n_block_align: 4,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt), S_OK);
        assert_eq!(
            MFInitMediaTypeFromWaveFormatEx(
                mt,
                &pcm_in as *const _ as *const u8,
                std::mem::size_of::<WaveFormatEx>() as u32,
            ),
            S_OK
        );

        let get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt, 7);
        let get_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut Guid) -> HRESULT =
            vslot(mt, 10);
        let mut sub = Guid::ZERO;
        assert_eq!(get_guid(mt, &MF_MT_SUBTYPE, &mut sub), S_OK);
        assert_eq!(sub, MF_AUDIO_FORMAT_PCM);
        let mut ch = 0u32;
        assert_eq!(get_u32(mt, &MF_MT_AUDIO_NUM_CHANNELS, &mut ch), S_OK);
        assert_eq!(ch, 2);

        let mut out_wf: *mut u8 = std::ptr::null_mut();
        let mut out_sz: u32 = 0;
        assert_eq!(
            MFCreateWaveFormatExFromMFMediaType(mt, &mut out_wf, &mut out_sz, 0),
            S_OK
        );
        assert_eq!(out_sz as usize, std::mem::size_of::<WaveFormatEx>());
        let wf_got = std::ptr::read_unaligned(out_wf as *const WaveFormatEx);
        assert_eq!({ wf_got.w_format_tag }, WAVE_FORMAT_PCM);
        assert_eq!({ wf_got.n_channels }, 2);
        assert_eq!({ wf_got.n_samples_per_sec }, 48_000);
        assert_eq!({ wf_got.w_bits_per_sample }, 16);
        assert_eq!({ wf_got.n_block_align }, 4);
        assert_eq!({ wf_got.n_avg_bytes_per_sec }, 192_000);
        CoTaskMemFree(out_wf as *mut c_void);

        // Force extensible flag produces 40-byte WAVEFORMATEXTENSIBLE
        assert_eq!(
            MFCreateWaveFormatExFromMFMediaType(
                mt,
                &mut out_wf,
                &mut out_sz,
                MF_WAVE_FORMAT_EX_CONVERT_FLAG_FORCE_EXTENSIBLE,
            ),
            S_OK
        );
        assert_eq!(out_sz as usize, std::mem::size_of::<WaveFormatExtensible>());
        let wfe_got = std::ptr::read_unaligned(out_wf as *const WaveFormatExtensible);
        assert_eq!({ wfe_got.format.w_format_tag }, WAVE_FORMAT_EXTENSIBLE);
        assert_eq!({ wfe_got.format.cb_size }, 22);
        assert_eq!({ wfe_got.sub_format }, MF_AUDIO_FORMAT_PCM);
        CoTaskMemFree(out_wf as *mut c_void);
        com_call_release(mt);

        // 2. 5.1 WAVEFORMATEXTENSIBLE (20 valid bits in 24-bit container + extra user data)
        let mut ext_buf = Vec::new();
        let wfe = WaveFormatExtensible {
            format: WaveFormatEx {
                w_format_tag: WAVE_FORMAT_EXTENSIBLE,
                n_channels: 6,
                n_samples_per_sec: 48_000,
                n_avg_bytes_per_sec: 864_000,
                n_block_align: 18,
                w_bits_per_sample: 24,
                cb_size: 22 + 4,
            },
            samples: 20,
            dw_channel_mask: 0x3F,
            sub_format: MF_AUDIO_FORMAT_PCM,
        };
        ext_buf.extend_from_slice(std::slice::from_raw_parts(
            &wfe as *const _ as *const u8,
            std::mem::size_of::<WaveFormatExtensible>(),
        ));
        ext_buf.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);

        let mut mt_ext: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_ext), S_OK);
        assert_eq!(
            MFInitMediaTypeFromWaveFormatEx(mt_ext, ext_buf.as_ptr(), ext_buf.len() as u32),
            S_OK
        );
        let mut mask = 0u32;
        let mut valid_bits = 0u32;
        assert_eq!(get_u32(mt_ext, &MF_MT_AUDIO_CHANNEL_MASK, &mut mask), S_OK);
        assert_eq!(mask, 0x3F);
        assert_eq!(
            get_u32(mt_ext, &MF_MT_AUDIO_VALID_BITS_PER_SAMPLE, &mut valid_bits),
            S_OK
        );
        assert_eq!(valid_bits, 20);

        assert_eq!(
            MFCreateWaveFormatExFromMFMediaType(mt_ext, &mut out_wf, &mut out_sz, 0),
            S_OK
        );
        assert_eq!(out_sz as usize, std::mem::size_of::<WaveFormatExtensible>() + 4);
        let wfe_out = std::ptr::read_unaligned(out_wf as *const WaveFormatExtensible);
        assert_eq!({ wfe_out.dw_channel_mask }, 0x3F);
        assert_eq!({ wfe_out.samples }, 20);
        assert_eq!(
            std::slice::from_raw_parts(out_wf.add(std::mem::size_of::<WaveFormatExtensible>()), 4),
            &[0xDE, 0xAD, 0xBE, 0xEF]
        );
        CoTaskMemFree(out_wf as *mut c_void);
        com_call_release(mt_ext);

        // 3. HE-AAC (HEAACWAVEINFO + 2-byte AudioSpecificConfig)
        let mut aac_buf = Vec::new();
        let aac = HeAacWaveInfo {
            wfx: WaveFormatEx {
                w_format_tag: WAVE_FORMAT_MPEG_HEAAC,
                n_channels: 2,
                n_samples_per_sec: 44_100,
                n_avg_bytes_per_sec: 16_000,
                n_block_align: 1,
                w_bits_per_sample: 0,
                cb_size: 12 + 2,
            },
            w_payload_type: 0,
            w_audio_profile_level_indication: 0x29,
            w_struct_type: 0,
            w_reserved1: 0,
            dw_reserved2: 0,
        };
        aac_buf.extend_from_slice(std::slice::from_raw_parts(
            &aac as *const _ as *const u8,
            std::mem::size_of::<HeAacWaveInfo>(),
        ));
        aac_buf.extend_from_slice(&[0x12, 0x10]);

        let mut mt_aac: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_aac), S_OK);
        assert_eq!(
            MFInitMediaTypeFromWaveFormatEx(mt_aac, aac_buf.as_ptr(), aac_buf.len() as u32),
            S_OK
        );
        let mut aac_sub = Guid::ZERO;
        assert_eq!(get_guid(mt_aac, &MF_MT_SUBTYPE, &mut aac_sub), S_OK);
        assert_eq!(aac_sub, MF_AUDIO_FORMAT_AAC);
        let mut prof = 0u32;
        assert_eq!(
            get_u32(mt_aac, &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, &mut prof),
            S_OK
        );
        assert_eq!(prof, 0x29);
        com_call_release(mt_aac);
    }
}

#[test]
fn mfplat_video_info_headers_image_size_stride_plane_and_compare() {
    use super::format_helpers::*;
    unsafe {
        // 1. MFCalculateImageSize, MFGetStrideForBitmapInfoHeader, MFGetPlaneSize
        let mut sz = 0u32;
        let mut stride = 0i32;

        // NV12 1920x1080 -> 1920 * 1080 * 3 / 2 = 3_110_400
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_NV12, 1920, 1080, &mut sz), S_OK);
        assert_eq!(sz, 3_110_400);
        assert_eq!(
            MFGetStrideForBitmapInfoHeader(make_fourcc(b'N', b'V', b'1', b'2'), 1920, &mut stride),
            S_OK
        );
        assert_eq!(stride, 1920);
        let mut plane = 0u32;
        assert_eq!(
            MFGetPlaneSize(make_fourcc(b'N', b'V', b'1', b'2'), 1920, 1080, &mut plane),
            S_OK
        );
        assert_eq!(plane, 3_110_400);

        // YV12 & I420 640x480 -> 640*480*3/2 = 460_800
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_YV12, 640, 480, &mut sz), S_OK);
        assert_eq!(sz, 460_800);
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_I420, 640, 480, &mut sz), S_OK);
        assert_eq!(sz, 460_800);

        // YUY2 320x240 -> 320*2*240 = 153_600
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_YUY2, 320, 240, &mut sz), S_OK);
        assert_eq!(sz, 153_600);

        // P010 1280x720 -> 1280*2*720 * 3 / 2 = 2_764_800
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_P010, 1280, 720, &mut sz), S_OK);
        assert_eq!(sz, 2_764_800);

        // RGB24 5x4 -> DWORD-aligned stride = -16 (bottom-up), image size = 64
        assert_eq!(MFGetStrideForBitmapInfoHeader(D3DFMT_R8G8B8, 5, &mut stride), S_OK);
        assert_eq!(stride, -16);
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_RGB24, 5, 4, &mut sz), S_OK);
        assert_eq!(sz, 64);

        // RGB32 / ARGB32 100x50 -> stride = -400, image size = 20_000
        assert_eq!(MFGetStrideForBitmapInfoHeader(D3DFMT_X8R8G8B8, 100, &mut stride), S_OK);
        assert_eq!(stride, -400);
        assert_eq!(MFCalculateImageSize(&MF_VIDEO_FORMAT_ARGB32, 100, 50, &mut sz), S_OK);
        assert_eq!(sz, 20_000);

        // Unknown format returns E_INVALIDARG (matching Wine 11.23 MFCalculateImageSize)
        let bogus = guid("deadbeef-0000-0000-0000-000000000000");
        assert_eq!(MFCalculateImageSize(&bogus, 16, 16, &mut sz), E_INVALIDARG);

        // 2. MFInitMediaTypeFromVideoInfoHeader (RGB24 bottom-up vs top-down negative height + aperture)
        let vih = VideoInfoHeaderRaw {
            rc_source: RectRaw { left: 0, top: 0, right: 320, bottom: 240 },
            rc_target: RectRaw { left: 0, top: 0, right: 320, bottom: 240 },
            dw_bit_rate: 1_500_000,
            dw_bit_error_rate: 0,
            avg_time_per_frame: 333_333, // ~30 fps (30000/1001 or 30/1)
            bmi_header: BitmapInfoHeaderRaw {
                bi_size: 40,
                bi_width: 320,
                bi_height: 240, // positive -> bottom-up -> negative default stride
                bi_planes: 1,
                bi_bit_count: 24,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
        };
        let mut mt_v1: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_v1), S_OK);
        // NULL subtype -> inferred from biBitCount == 24 as MFVideoFormat_RGB24
        assert_eq!(
            MFInitMediaTypeFromVideoInfoHeader(
                mt_v1,
                &vih as *const _ as *const u8,
                std::mem::size_of::<VideoInfoHeaderRaw>() as u32,
                std::ptr::null(),
            ),
            S_OK
        );
        let get_u32: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32) -> HRESULT =
            vslot(mt_v1, 7);
        let get_u64: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u64) -> HRESULT =
            vslot(mt_v1, 8);
        let get_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut Guid) -> HRESULT =
            vslot(mt_v1, 10);
        let mut got_sub = Guid::ZERO;
        assert_eq!(get_guid(mt_v1, &MF_MT_SUBTYPE, &mut got_sub), S_OK);
        assert_eq!(got_sub, MF_VIDEO_FORMAT_RGB24);
        let mut fsize = 0u64;
        assert_eq!(get_u64(mt_v1, &MF_MT_FRAME_SIZE, &mut fsize), S_OK);
        assert_eq!((fsize >> 32, fsize & 0xFFFF_FFFF), (320, 240));
        let mut def_stride = 0u32;
        assert_eq!(get_u32(mt_v1, &MF_MT_DEFAULT_STRIDE, &mut def_stride), S_OK);
        assert_eq!(def_stride as i32, -960);

        // Negative height -> top-down positive stride with explicit MFVideoFormat_RGB24 subtype
        let mut vih_td = vih;
        vih_td.bmi_header.bi_height = -240;
        let mut mt_td: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_td), S_OK);
        assert_eq!(
            MFInitMediaTypeFromVideoInfoHeader(
                mt_td,
                &vih_td as *const _ as *const u8,
                std::mem::size_of::<VideoInfoHeaderRaw>() as u32,
                &MF_VIDEO_FORMAT_RGB24,
            ),
            S_OK
        );
        assert_eq!(get_u32(mt_td, &MF_MT_DEFAULT_STRIDE, &mut def_stride), S_OK);
        assert_eq!(def_stride as i32, 960);

        // 3. MFInitMediaTypeFromVideoInfoHeader2 with DXVA_ExtendedFormat colorinfo + NV12
        // DXVA_ExtendedFormat: bit 7=COLORINFO_PRESENT, 12..15=NominalRange(2),
        // 15..18=TransferMatrix(2), 22..27=Primaries(2), 27..32=TransferFunction(5)
        let vih2 = VideoInfoHeader2Raw {
            rc_source: RectRaw { left: 0, top: 0, right: 1280, bottom: 720 },
            rc_target: RectRaw { left: 0, top: 0, right: 1280, bottom: 720 },
            dw_bit_rate: 4_000_000,
            dw_bit_error_rate: 0,
            avg_time_per_frame: 166_667, // 60 fps
            dw_interlace_flags: 0,
            dw_copy_protect_flags: 0,
            dw_pict_aspect_ratio_x: 16,
            dw_pict_aspect_ratio_y: 9,
            dw_control_flags: 0x0000_0080 | (2 << 12) | (2 << 15) | (2 << 22) | (5 << 27),
            dw_reserved2: 0,
            bmi_header: BitmapInfoHeaderRaw {
                bi_size: 40,
                bi_width: 1280,
                bi_height: 720,
                bi_planes: 1,
                bi_bit_count: 12,
                bi_compression: make_fourcc(b'N', b'V', b'1', b'2'),
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
        };
        let mut mt_v2: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut mt_v2), S_OK);
        assert_eq!(
            MFInitMediaTypeFromVideoInfoHeader2(
                mt_v2,
                &vih2 as *const _ as *const u8,
                std::mem::size_of::<VideoInfoHeader2Raw>() as u32,
                &MF_VIDEO_FORMAT_NV12,
            ),
            S_OK
        );
        let mut yuv_mat = 0u32;
        assert_eq!(get_u32(mt_v2, &MF_MT_YUV_MATRIX, &mut yuv_mat), S_OK);
        assert_eq!(yuv_mat, 2);
        let mut nom_rng = 0u32;
        assert_eq!(get_u32(mt_v2, &MF_MT_VIDEO_NOMINAL_RANGE, &mut nom_rng), S_OK);
        assert_eq!(nom_rng, 2);
        let mut primaries = 0u32;
        assert_eq!(get_u32(mt_v2, &MF_MT_VIDEO_PRIMARIES, &mut primaries), S_OK);
        assert_eq!(primaries, 2);
        let mut xfer = 0u32;
        assert_eq!(get_u32(mt_v2, &MF_MT_TRANSFER_FUNCTION, &mut xfer), S_OK);
        assert_eq!(xfer, 5);

        // 4. MFCompareFullToPartialMediaType
        let mut partial: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateMediaType(&mut partial), S_OK);
        let set_guid: unsafe extern "win64" fn(*mut c_void, *const Guid, *const Guid) -> HRESULT =
            vslot(partial, 24);
        assert_eq!(set_guid(partial, &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO), S_OK);
        assert_eq!(set_guid(partial, &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12), S_OK);
        assert_eq!(MFCompareFullToPartialMediaType(mt_v2, partial), TRUE);
        assert_eq!(MFCompareFullToPartialMediaType(mt_v1, partial), FALSE);

        // 5. Frame rate helpers & MFllMulDiv
        let mut atpf = 0u64;
        assert_eq!(MFFrameRateToAverageTimePerFrame(30, 1, &mut atpf), S_OK);
        assert_eq!(atpf, 333_333);
        let (mut num, mut den) = (0u32, 0u32);
        assert_eq!(MFAverageTimePerFrameToFrameRate(333_333, &mut num, &mut den), S_OK);
        assert_eq!((num, den), (30, 1));
        assert_eq!(MFllMulDiv(1_000_000_000_000, 3, 2, 0), 1_500_000_000_000);
        assert_eq!(MFllMulDiv(10, 5, 0, 0), i64::MAX);

        com_call_release(partial);
        com_call_release(mt_v2);
        com_call_release(mt_td);
        com_call_release(mt_v1);
    }
}

#[test]
fn mfplat_2d_planar_buffers_and_1d_2d_lock_exclusion() {
    use super::format_helpers::make_fourcc;
    unsafe {
        // Test NV12, YV12, I420, P010 planar 2D buffers with ContiguousCopyFrom/To + 1D lock shadow!
        let cases = [
            (make_fourcc(b'N', b'V', b'1', b'2'), 10u32, 4u32, 60u32),  // 10*4 + 10*2 = 60
            (make_fourcc(b'Y', b'V', b'1', b'2'), 10u32, 4u32, 60u32),  // 10*4 + 5*2 + 5*2 = 60
            (make_fourcc(b'I', b'4', b'2', b'0'), 10u32, 4u32, 60u32),  // 60
            (make_fourcc(b'P', b'0', b'1', b'0'), 10u32, 4u32, 120u32), // 20*4 + 20*2 = 120
        ];

        for (fcc, w, h, expected_contig) in cases {
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreate2DMediaBuffer(w, h, fcc, FALSE, &mut buf), S_OK);

            let mut b2d: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(buf, &IID_IMF2DBuffer, &mut b2d), S_OK);

            let lock_1d: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
                vslot(buf, 3);
            let unlock_1d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf, 4);
            let lock_2d: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut i32) -> HRESULT =
                vslot(b2d, 3);
            let unlock_2d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(b2d, 4);
            let get_contig_len: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                vslot(b2d, 7);
            let copy_to: unsafe extern "win64" fn(*mut c_void, *mut u8, u32) -> HRESULT =
                vslot(b2d, 8);
            let copy_from: unsafe extern "win64" fn(*mut c_void, *const u8, u32) -> HRESULT =
                vslot(b2d, 9);

            let mut clen = 0u32;
            assert_eq!(get_contig_len(b2d, &mut clen), S_OK);
            assert_eq!(clen, expected_contig);

            // Round-trip via ContiguousCopyFrom -> ContiguousCopyTo
            let src_pattern: Vec<u8> = (0..clen).map(|i| ((i * 37 + 11) & 0xFF) as u8).collect();
            assert_eq!(copy_from(b2d, src_pattern.as_ptr(), clen), S_OK);
            let mut dst_buf = vec![0u8; clen as usize];
            assert_eq!(copy_to(b2d, dst_buf.as_mut_ptr(), clen), S_OK);
            assert_eq!(dst_buf, src_pattern);

            // Mutual exclusion: Lock2D blocks Lock1D (and nested Lock2D increments lock count),
            // Lock1D blocks Lock2D.
            let mut p2d: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            assert_eq!(lock_2d(b2d, &mut p2d, &mut pitch), S_OK);
            assert!(pitch >= (w as i32));
            let mut p1d: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                lock_1d(buf, &mut p1d, std::ptr::null_mut(), std::ptr::null_mut()),
                MF_E_INVALIDREQUEST
            );
            // Nested Lock2D is allowed and still blocks 1D Lock until balanced Unlock2D
            assert_eq!(lock_2d(b2d, &mut p2d, &mut pitch), S_OK);
            assert_eq!(unlock_2d(b2d), S_OK);
            assert_eq!(
                lock_1d(buf, &mut p1d, std::ptr::null_mut(), std::ptr::null_mut()),
                MF_E_INVALIDREQUEST
            );
            assert_eq!(unlock_2d(b2d), S_OK);

            // 1D Lock shadow reads contiguous layout, modifies a byte, and Unlock writes it back!
            let mut cur_len = 0u32;
            assert_eq!(lock_1d(buf, &mut p1d, std::ptr::null_mut(), &mut cur_len), S_OK);
            assert_eq!(cur_len, clen);
            assert_eq!(std::slice::from_raw_parts(p1d, clen as usize), src_pattern.as_slice());
            // Lock2D must fail while 1D lock is held
            assert_eq!(lock_2d(b2d, &mut p2d, &mut pitch), MF_E_INVALIDREQUEST);
            *p1d.add((clen - 1) as usize) ^= 0x5A;
            assert_eq!(unlock_1d(buf), S_OK);

            let mut dst_after = vec![0u8; clen as usize];
            assert_eq!(copy_to(b2d, dst_after.as_mut_ptr(), clen), S_OK);
            assert_eq!(dst_after[(clen - 1) as usize], src_pattern[(clen - 1) as usize] ^ 0x5A);

            com_call_release(b2d);
            com_call_release(buf);
        }

        // Test IMC1 / IMC3 full-stride chroma layout (contiguous_bytes == 2 * row_bytes * height)
        // Regression test ensuring ContiguousCopyFrom/To and 1D shadow Lock/Unlock never overflow!
        for fcc in [make_fourcc(b'I', b'M', b'C', b'1'), make_fourcc(b'I', b'M', b'C', b'3')] {
            let (w, h) = (10u32, 4u32);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreate2DMediaBuffer(w, h, fcc, FALSE, &mut buf), S_OK);
            let mut b2d: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(buf, &IID_IMF2DBuffer, &mut b2d), S_OK);

            let lock_1d: unsafe extern "win64" fn(*mut c_void, *mut *mut u8, *mut u32, *mut u32) -> HRESULT =
                vslot(buf, 3);
            let unlock_1d: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(buf, 4);
            let get_contig_len: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
                vslot(b2d, 7);
            let copy_to: unsafe extern "win64" fn(*mut c_void, *mut u8, u32) -> HRESULT =
                vslot(b2d, 8);
            let copy_from: unsafe extern "win64" fn(*mut c_void, *const u8, u32) -> HRESULT =
                vslot(b2d, 9);

            let mut clen = 0u32;
            assert_eq!(get_contig_len(b2d, &mut clen), S_OK);
            // IMC1/IMC3 has bpp=16, alignment=3 -> row_bytes = (10 * 2 + 3) & !3 = 20,
            // plane_size = row_bytes * height * 2 = 20 * 4 * 2 = 160 (matching Wine 11.23 buffer.c).
            let row_bytes = 20usize;
            assert_eq!(clen, (row_bytes * (h as usize) * 2) as u32);

            // Fill luma + active half-width chroma rows (zeros in chroma row right-half padding)
            let mut src_imc = vec![0u8; clen as usize];
            for r in 0..(h as usize) {
                for c in 0..row_bytes {
                    src_imc[r * row_bytes + c] = ((r * 17 + c + 1) & 0xFF) as u8;
                }
                for c in 0..(row_bytes / 2) {
                    src_imc[(h as usize + r) * row_bytes + c] = ((r * 29 + c + 0x80) & 0xFF) as u8;
                }
            }
            assert_eq!(copy_from(b2d, src_imc.as_ptr(), clen), S_OK);
            let mut dst_imc = vec![0u8; clen as usize];
            assert_eq!(copy_to(b2d, dst_imc.as_mut_ptr(), clen), S_OK);
            assert_eq!(dst_imc, src_imc);

            // 1D Lock shadow must allocate full 160 bytes and write back modified active chroma byte
            let mut p1d: *mut u8 = std::ptr::null_mut();
            let mut cur_len = 0u32;
            assert_eq!(lock_1d(buf, &mut p1d, std::ptr::null_mut(), &mut cur_len), S_OK);
            assert_eq!(cur_len, clen);
            let target_off = (h as usize + 3) * row_bytes + (row_bytes / 2 - 1);
            assert_eq!(*p1d.add(target_off), src_imc[target_off]);
            *p1d.add(target_off) ^= 0x3C;
            assert_eq!(unlock_1d(buf), S_OK);

            let mut after_imc = vec![0u8; clen as usize];
            assert_eq!(copy_to(b2d, after_imc.as_mut_ptr(), clen), S_OK);
            assert_eq!(after_imc[target_off], src_imc[target_off] ^ 0x3C);

            com_call_release(b2d);
            com_call_release(buf);
        }
    }
}

#[test]
fn mfplat_serial_work_queues_timers_cancel_local_mft_and_event_shutdown() {
    use crate::com::{com_call_add_ref, com_call_slot, read_guid, register_vtable, write_null_out};
    use crate::types::{E_NOINTERFACE, E_NOTIMPL};
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    unsafe {
        assert_eq!(MFStartup(MF_VERSION, 0), S_OK);

        // Helper COM callback recording execution order and checking zero concurrent overlap.
        #[repr(C)]
        struct SerialCb {
            vtbl: *const usize,
            refs: AtomicU32,
            active: Arc<AtomicUsize>,
            overlap_seen: Arc<AtomicBool>,
            order: Arc<(Mutex<Vec<u32>>, Condvar)>,
        }
        unsafe extern "win64" fn scb_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown || g == IID_IMFAsyncCallback {
                (&*(this as *const SerialCb)).refs.fetch_add(1, Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn scb_add_ref(this: usize) -> u32 {
            (&*(this as *const SerialCb)).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn scb_release(this: usize) -> u32 {
            let c = &*(this as *const SerialCb);
            let prev = c.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut SerialCb));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn scb_get_params(_this: usize, _f: *mut u32, _q: *mut u32) -> HRESULT {
            E_NOTIMPL
        }
        unsafe extern "win64" fn scb_invoke(this: usize, ar: *mut c_void) -> HRESULT {
            let c = &*(this as *const SerialCb);
            if c.active.fetch_add(1, Ordering::SeqCst) != 0 {
                c.overlap_seen.store(true, Ordering::SeqCst);
            }
            // Read item index from state IMFAttributes
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(ar, 3, (&mut st as *mut *mut c_void) as u64, 0, 0), S_OK);
            let k = guid("aaaaaaaa-0000-0000-0000-000000000001");
            let mut idx = 0u32;
            assert_eq!(com_call_slot(st, 7, (&k as *const Guid) as u64, (&mut idx as *mut u32) as u64, 0), S_OK);
            com_call_release(st);
            std::thread::sleep(std::time::Duration::from_millis(1));
            {
                let (m, cv) = &*c.order;
                m.lock().unwrap().push(idx);
                cv.notify_all();
            }
            c.active.fetch_sub(1, Ordering::SeqCst);
            S_OK
        }
        static SCB_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let scb_vtbl = SCB_VTBL.get_or_init(|| {
            register_vtable([
                scb_qi as *const () as usize,
                scb_add_ref as *const () as usize,
                scb_release as *const () as usize,
                scb_get_params as *const () as usize,
                scb_invoke as *const () as usize,
            ])
        });

        let active = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicBool::new(false));
        let order = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let cb = Box::into_raw(Box::new(SerialCb {
            vtbl: scb_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            active: Arc::clone(&active),
            overlap_seen: Arc::clone(&overlap),
            order: Arc::clone(&order),
        })) as *mut c_void;

        // 1. Serial work queue over MULTITHREADED enforces strict FIFO & non-overlapping execution
        let mut sq1 = 0u32;
        assert_eq!(
            MFAllocateSerialWorkQueue(MFASYNC_CALLBACK_QUEUE_MULTITHREADED, &mut sq1),
            S_OK
        );
        // Chained serial queue targeting sq1
        let mut sq2 = 0u32;
        assert_eq!(MFAllocateSerialWorkQueue(sq1, &mut sq2), S_OK);
        assert_eq!(MFLockWorkQueue(sq2), S_OK);

        let k = guid("aaaaaaaa-0000-0000-0000-000000000001");
        const N: u32 = 16;
        for i in 0..N {
            let mut st: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateAttributes(&mut st, 1), S_OK);
            assert_eq!(com_call_slot(st, 21, (&k as *const Guid) as u64, i as u64, 0), S_OK);
            assert_eq!(MFPutWorkItem2(sq2, 0, cb, st), S_OK);
            com_call_release(st);
        }

        {
            let (m, cv) = &*order;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while g.len() < N as usize {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "serial work queue timed out");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert_eq!(*g, (0..N).collect::<Vec<u32>>());
        }
        assert!(!overlap.load(Ordering::SeqCst), "serial queue ran items concurrently!");
        assert_eq!(MFUnlockWorkQueue(sq2), S_OK);
        assert_eq!(MFUnlockWorkQueue(sq2), S_OK);
        assert_eq!(MFUnlockWorkQueue(sq1), S_OK);

        // 2. MFScheduleWorkItem / MFCancelWorkItem / MFGetTimerPeriodicity
        let mut period = 0u32;
        assert_eq!(MFGetTimerPeriodicity(&mut period), S_OK);
        assert!(period > 0);

        let mut cancel_key = 0u64;
        let mut st_cancel: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut st_cancel, 1), S_OK);
        assert_eq!(com_call_slot(st_cancel, 21, (&k as *const Guid) as u64, 999, 0), S_OK);
        // Schedule 5 seconds in the future and immediately cancel -> must never fire
        assert_eq!(MFScheduleWorkItem(cb, st_cancel, -5000, &mut cancel_key), S_OK);
        assert_ne!(cancel_key, 0);
        assert_eq!(MFCancelWorkItem(cancel_key), S_OK);
        assert_eq!(MFCancelWorkItem(cancel_key), MF_E_NOT_FOUND);
        com_call_release(st_cancel);

        // Schedule 20ms in the future -> fires cleanly
        let mut fire_key = 0u64;
        let mut st_fire: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateAttributes(&mut st_fire, 1), S_OK);
        assert_eq!(com_call_slot(st_fire, 21, (&k as *const Guid) as u64, 777, 0), S_OK);
        assert_eq!(MFScheduleWorkItem(cb, st_fire, -20, &mut fire_key), S_OK);
        com_call_release(st_fire);
        {
            let (m, cv) = &*order;
            let mut g = m.lock().unwrap();
            let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !g.contains(&777) {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                assert!(!rem.is_zero(), "scheduled work item timed out");
                let (ng, _) = cv.wait_timeout(g, rem).unwrap();
                g = ng;
            }
            assert!(!g.contains(&999), "cancelled work item must not fire");
        }
        // Extreme negative timeout (i64::MIN) must NOT panic on Instant arithmetic and must cancel cleanly.
        let mut min_key = 0u64;
        assert_eq!(MFScheduleWorkItem(cb, std::ptr::null_mut(), i64::MIN, &mut min_key), S_OK);
        assert_ne!(min_key, 0);
        assert_eq!(MFCancelWorkItem(min_key), S_OK);

        com_call_release(cb);

        // 3. IMFMediaEventQueue blocking GetEvent(0) woken by Shutdown() returns MF_E_SHUTDOWN
        let mut eq: *mut c_void = std::ptr::null_mut();
        assert_eq!(MFCreateEventQueue(&mut eq), S_OK);
        com_call_add_ref(eq);
        let eq_addr = eq as usize;
        let waiter = std::thread::spawn(move || {
            let mut ev: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot(
                eq_addr as *mut c_void,
                3,
                0,
                (&mut ev as *mut *mut c_void) as u64,
                0,
            );
            if !ev.is_null() {
                com_call_release(ev);
            }
            com_call_release(eq_addr as *mut c_void);
            hr
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        // IMFMediaEventQueue::Shutdown = slot 9
        assert_eq!(com_call_slot(eq, 9, 0, 0, 0), S_OK);
        assert_eq!(waiter.join().unwrap(), MF_E_SHUTDOWN);
        com_call_release(eq);

        // 4. MFTRegisterLocal + MFTEnumEx + MFTUnregisterLocal
        #[repr(C)]
        struct LocalCf {
            vtbl: *const usize,
            refs: AtomicU32,
        }
        unsafe extern "win64" fn cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            write_null_out(ppv);
            let g = read_guid(riid).unwrap();
            if g == IID_IUnknown {
                (&*(this as *const LocalCf)).refs.fetch_add(1, Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                return S_OK;
            }
            E_NOINTERFACE
        }
        unsafe extern "win64" fn cf_add_ref(this: usize) -> u32 {
            (&*(this as *const LocalCf)).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn cf_release(this: usize) -> u32 {
            let c = &*(this as *const LocalCf);
            let prev = c.refs.fetch_sub(1, Ordering::Release);
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut LocalCf));
                0
            } else {
                prev.saturating_sub(1)
            }
        }
        unsafe extern "win64" fn cf_create(_this: usize, _outer: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
            let mut a: *mut c_void = std::ptr::null_mut();
            let hr = MFCreateAttributes(&mut a, 1);
            if hr < 0 {
                return hr;
            }
            let qhr = com_call_qi(a, &read_guid(riid).unwrap(), ppv);
            com_call_release(a);
            qhr
        }
        unsafe extern "win64" fn cf_lock(_this: usize, _lock: BOOL) -> HRESULT {
            S_OK
        }
        static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let cf_vtbl = CF_VTBL.get_or_init(|| {
            register_vtable([
                cf_qi as *const () as usize,
                cf_add_ref as *const () as usize,
                cf_release as *const () as usize,
                cf_create as *const () as usize,
                cf_lock as *const () as usize,
            ])
        });
        let cf = Box::into_raw(Box::new(LocalCf {
            vtbl: cf_vtbl.as_ptr(),
            refs: AtomicU32::new(1),
        })) as *mut c_void;

        let local_cat = guid("99999999-1111-2222-3333-444444444444");
        let name_w = crate::strings::to_wide_z("Local Test MFT");
        let in_t = mft_enum::MftRegisterTypeInfo {
            guid_major_type: format_helpers::MF_MEDIA_TYPE_VIDEO,
            guid_subtype: format_helpers::MF_VIDEO_FORMAT_YUY2,
        };
        let out_t = mft_enum::MftRegisterTypeInfo {
            guid_major_type: format_helpers::MF_MEDIA_TYPE_VIDEO,
            guid_subtype: format_helpers::MF_VIDEO_FORMAT_RGB32,
        };
        assert_eq!(
            MFTRegisterLocal(cf, &local_cat, name_w.as_ptr(), 0, 1, &in_t, 1, &out_t),
            S_OK
        );
        let mut acts: *mut *mut c_void = std::ptr::null_mut();
        let mut cnt = 0u32;
        assert_eq!(
            MFTEnumEx(
                &local_cat,
                mft_enum::MFT_ENUM_FLAG_LOCALMFT,
                &in_t,
                &out_t,
                &mut acts,
                &mut cnt
            ),
            S_OK
        );
        assert_eq!(cnt, 1);
        let act = std::ptr::read_unaligned(acts);
        let mut inst: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com_call_slot(
                act,
                33,
                (&IID_IMFAttributes as *const Guid) as u64,
                (&mut inst as *mut *mut c_void) as u64,
                0,
            ),
            S_OK
        );
        assert!(!inst.is_null());
        com_call_release(inst);
        com_call_release(act);
        CoTaskMemFree(acts as *mut c_void);

        assert_eq!(MFTUnregisterLocal(cf), S_OK);
        assert_eq!(com_call_release(cf), 0);
        assert_eq!(MFShutdown(), S_OK);
    }
}
