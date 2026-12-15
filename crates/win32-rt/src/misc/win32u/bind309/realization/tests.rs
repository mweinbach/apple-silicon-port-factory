use super::{
    NtOpenCompositionSurfaceDirtyRegion, NtOpenCompositionSurfaceRealizationInfo, STRIDE,
};
use crate::handles;
use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId};
use crate::kernel32::threads::{CloseHandle, CreateEventW, DuplicateHandle};
use crate::misc::dcomp;
use crate::misc::win32u::bind309::tests::{
    build_buffer_info, close_kmt_device, make_shared_resource, open_kmt_device, AlignedPage,
};
use crate::misc::win32u::bind309::{
    read_u32_le, read_u64_le, NtBindCompositionSurface, NtUnBindCompositionSurface,
    CSM_BUFFER_INFO_SIZE, CSM_MAX_REALIZATIONS, CSM_REALIZATIONS_OFFSET, STATUS_NOT_FOUND,
};
use crate::misc::win32u::{composition, dconn, kmt};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::{FALSE, HANDLE, S_OK, TRUE};
use std::ptr::{null, null_mut};
use std::sync::Arc;

const DIRTY_REGION_SIZE: usize = 0xa4;
const METADATA_SIZE: usize = 24;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_STRIDE: usize = 0x4000;
const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

struct ConnGuard(HANDLE);

impl ConnGuard {
    unsafe fn connect() -> Self {
        let mut h: HANDLE = null_mut();
        assert_eq!(
            dconn::NtDCompositionCreateConnection(1, null_mut(), &mut h),
            STATUS_SUCCESS
        );
        assert!(!h.is_null());
        assert!(dconn::connected_peer().is_some());
        Self(h)
    }

    unsafe fn disconnect(mut self) {
        let h = std::mem::replace(&mut self.0, null_mut());
        assert_eq!(dconn::NtDCompositionDestroyConnection(h), STATUS_SUCCESS);
        assert!(dconn::connected_peer().is_none());
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = dconn::NtDCompositionDestroyConnection(self.0);
            }
        }
    }
}

fn sample_metadata(seed: u8) -> [u8; METADATA_SIZE] {
    std::array::from_fn(|i| seed.wrapping_add((i as u8).wrapping_mul(11)))
}

fn build_buffer_info_with_metadata(
    h_resource: HANDLE,
    realization_type: u32,
    tag_byte: u8,
    metadata: &[u8; METADATA_SIZE],
) -> [u8; CSM_BUFFER_INFO_SIZE] {
    let mut info = build_buffer_info(h_resource, 1, 0, 0, 0, realization_type, tag_byte);
    info[CSM_REALIZATIONS_OFFSET + 8..CSM_REALIZATIONS_OFFSET + 8 + METADATA_SIZE]
        .copy_from_slice(metadata);
    info
}

fn read_handle_le(buf: &[u8], offset: usize) -> HANDLE {
    read_u64_le(buf, offset) as usize as HANDLE
}

fn assert_full_dirty_region(region: &[u8]) {
    assert_eq!(region.len(), DIRTY_REGION_SIZE);
    assert!(region[..0xa0].iter().all(|&b| b == 0));
    assert_eq!(read_u32_le(region, 0xa0), u32::MAX);
}

fn assert_zero_region(region: &[u8]) {
    assert_eq!(region.len(), DIRTY_REGION_SIZE);
    assert!(region.iter().all(|&b| b == 0));
}

#[test]
fn missing_connection_and_input_validation_precedence() {
    unsafe {
        assert!(dconn::connected_peer().is_none());

        let mut h_surf: HANDLE = null_mut();
        assert_eq!(
            composition::NtCreateCompositionSurfaceHandle(
                0,
                dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                &mut h_surf,
            ),
            STATUS_SUCCESS
        );

        let guard_pair = VirtualAlloc(
            null_mut(),
            PAGE_STRIDE * 2,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        ) as *mut u8;
        assert!(!guard_pair.is_null());
        let mut old_prot = 0u32;
        assert_eq!(
            VirtualProtect(
                guard_pair.add(PAGE_STRIDE).cast(),
                PAGE_STRIDE,
                PAGE_NOACCESS,
                &mut old_prot,
            ),
            TRUE
        );
        let noaccess = guard_pair.add(PAGE_STRIDE);

        let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
            as *mut u8;
        assert!(!ro_page.is_null());
        assert_eq!(
            VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
            TRUE
        );

        let id = 1u64;
        let mut count = 2u32;
        let mut info = [0xAAu8; STRIDE * 2];
        let valid_record = [0u8; STRIDE];
        let mut region = [0xCCu8; DIRTY_REGION_SIZE];

        teb::set_last_error(0x3092_1111);

        // Disconnected: RealizationInfo validates NULL pointers, binding_id read, and count access before the DWM gate.
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(null_mut(), null(), noaccess.cast(), info.as_mut_ptr()),
            STATUS_INVALID_PARAMETER
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(null_mut(), noaccess.cast(), null_mut(), info.as_mut_ptr()),
            STATUS_INVALID_PARAMETER
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                guard_pair.add(PAGE_STRIDE - 4).cast(),
                &mut count,
                info.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, ro_page.cast(), info.as_mut_ptr()),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                &id,
                guard_pair.add(PAGE_STRIDE - 2).cast(),
                info.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(null_mut(), &id, &mut count, info.as_mut_ptr()),
            STATUS_ACCESS_DENIED
        );
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, &mut count, info.as_mut_ptr()),
            STATUS_ACCESS_DENIED
        );
        assert_eq!(count, 2);
        assert!(info.iter().all(|&b| b == 0xAA));

        // Disconnected: DirtyRegion validates region output first, then inputs (zeroing region), before the DWM gate.
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(null_mut(), noaccess.cast(), noaccess, null_mut()),
            STATUS_INVALID_PARAMETER
        );
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(null_mut(), null(), null(), ro_page),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                &id,
                valid_record.as_ptr(),
                guard_pair.add(PAGE_STRIDE - 0x50),
            ),
            STATUS_ACCESS_VIOLATION
        );

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, null(), valid_record.as_ptr(), region.as_mut_ptr()),
            STATUS_INVALID_PARAMETER
        );
        assert_zero_region(&region);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, &id, null(), region.as_mut_ptr()),
            STATUS_INVALID_PARAMETER
        );
        assert_zero_region(&region);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                guard_pair.add(PAGE_STRIDE - 4).cast(),
                valid_record.as_ptr(),
                region.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_zero_region(&region);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                &id,
                guard_pair.add(PAGE_STRIDE - 0x10),
                region.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_zero_region(&region);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                null_mut(),
                &id,
                valid_record.as_ptr(),
                region.as_mut_ptr(),
            ),
            STATUS_ACCESS_DENIED
        );
        assert_zero_region(&region);

        assert_eq!(teb::last_error(), 0x3092_1111);

        // With a bound native resource: missing connection blocks both calls; connecting unblocks; disconnecting re-blocks.
        if let Some((ad, dev)) = open_kmt_device() {
            let mut page = AlignedPage([0u8; 4096]);
            let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());
            let meta = sample_metadata(0x13);
            let bind_in = build_buffer_info_with_metadata(h_res, 2, 0x10, &meta);
            let mut bound_id = 0u64;
            assert_eq!(
                NtBindCompositionSurface(h_surf, 0, 0, 0, bind_in.as_ptr(), &mut bound_id),
                STATUS_SUCCESS
            );
            assert_eq!(bound_id, 1);

            count = 1;
            info.fill(0xAA);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(h_surf, &bound_id, &mut count, info.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(count, 1);
            assert!(info.iter().all(|&b| b == 0xAA));

            region.fill(0xCC);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h_surf, &bound_id, valid_record.as_ptr(), region.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_zero_region(&region);

            let conn = ConnGuard::connect();
            count = 1;
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(h_surf, &bound_id, &mut count, info.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(count, 1);
            let h_real = read_handle_le(&info, 8);
            assert!(!h_real.is_null());
            region.fill(0xCC);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h_surf, &bound_id, info.as_ptr(), region.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_full_dirty_region(&region);
            assert_eq!(CloseHandle(h_real), TRUE);

            conn.disconnect();

            count = 2;
            info.fill(0xBB);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(h_surf, &bound_id, &mut count, info.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(count, 2);
            assert!(info.iter().all(|&b| b == 0xBB));

            region.fill(0xDD);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h_surf, &bound_id, valid_record.as_ptr(), region.as_mut_ptr()),
                STATUS_ACCESS_DENIED
            );
            assert_zero_region(&region);

            assert_eq!(NtUnBindCompositionSurface(h_surf, 0), STATUS_SUCCESS);
            assert_eq!(CloseHandle(h_res), TRUE);
            let mut dpkt = [0u8; 24];
            kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
            assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
            close_kmt_device(ad, dev);
        }

        assert_eq!(CloseHandle(h_surf), TRUE);
        assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);
        assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);
    }
}

#[test]
fn metadata_handle_lifetime_exact_id_stale_history_and_surface_aliasing() {
    unsafe {
        assert!(dconn::connected_peer().is_none());
        let Some((ad, dev)) = open_kmt_device() else {
            return;
        };
        let _conn = ConnGuard::connect();

        let mut page1 = AlignedPage([0u8; 4096]);
        let mut page2 = AlignedPage([0u8; 4096]);
        let (res1, h_res1) = make_shared_resource(dev, page1.0.as_mut_ptr());
        let (res2, h_res2) = make_shared_resource(dev, page2.0.as_mut_ptr());
        let res1_obj = handles::get(h_res1).unwrap();
        assert_eq!(Arc::strong_count(&res1_obj), 2);

        let mut h_surf: HANDLE = null_mut();
        assert_eq!(
            composition::NtCreateCompositionSurfaceHandle(
                0,
                dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                &mut h_surf,
            ),
            STATUS_SUCCESS
        );

        let pid = GetCurrentProcessId() as i32;
        let cur = GetCurrentProcess();
        let mut h_alias_dcomp: HANDLE = null_mut();
        let mut h_alias_win32: HANDLE = null_mut();
        assert_eq!(
            composition::NtDCompositionDuplicateHandleToProcess(h_surf, pid, &mut h_alias_dcomp),
            STATUS_SUCCESS
        );
        assert_eq!(
            DuplicateHandle(
                cur,
                h_surf,
                cur,
                &mut h_alias_win32,
                0,
                FALSE,
                DUPLICATE_SAME_ACCESS,
            ),
            TRUE
        );

        let meta1 = sample_metadata(0x21);
        let meta2 = sample_metadata(0x55);
        let meta3 = sample_metadata(0x89);
        let in1 = build_buffer_info_with_metadata(h_res1, 2, 0x11, &meta1);
        let mut id1 = 0u64;
        assert_eq!(
            NtBindCompositionSurface(h_surf, 0, 0, 0, in1.as_ptr(), &mut id1),
            STATUS_SUCCESS
        );
        assert_eq!(id1, 1);
        assert_eq!(Arc::strong_count(&res1_obj), 3);

        // Closing caller's source NT handle and destroying the local KMT resource keeps the bound resource live.
        assert_eq!(CloseHandle(h_res1), TRUE);
        assert_eq!(Arc::strong_count(&res1_obj), 2);
        let mut dpkt = [0u8; 24];
        kmt::write(dpkt.as_mut_ptr(), 0, [dev, res1]);
        assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);

        // Size queries (capacity == 0 or info == NULL) publish count == 1 without touching info or minting a handle.
        let mut buf = [0xE5u8; STRIDE * 3 + 8];
        let mut count = 0u32;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &mut count, buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);
        assert!(buf.iter().all(|&b| b == 0xE5));

        count = CSM_MAX_REALIZATIONS + 5;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &mut count, null_mut()),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);

        // Non-null info with capacity > CSM_MAX_REALIZATIONS returns STATUS_NO_MEMORY without mutating outputs.
        count = CSM_MAX_REALIZATIONS + 1;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &mut count, buf.as_mut_ptr()),
            STATUS_NO_MEMORY
        );
        assert_eq!(count, CSM_MAX_REALIZATIONS + 1);
        assert!(buf.iter().all(|&b| b == 0xE5));

        // Exact ID only: 0 is not a latest-ID alias and unknown IDs fail with STATUS_NOT_FOUND.
        let zero_id = 0u64;
        let missing_id = 999u64;
        let mut region = [0xAAu8; DIRTY_REGION_SIZE];
        let zero_rec = [0u8; STRIDE];
        for bad_id in [zero_id, missing_id] {
            count = 3;
            buf.fill(0xD4);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(h_surf, &bad_id, &mut count, buf.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert_eq!(count, 3);
            assert!(buf.iter().all(|&b| b == 0xD4));

            region.fill(0xAA);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h_surf, &bad_id, zero_rec.as_ptr(), region.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert_zero_region(&region);
        }

        // Open realization info and dirty region via original handle and both duplicated surface aliases.
        let mut minted = [null_mut(); 3];
        for (idx, h) in [h_surf, h_alias_dcomp, h_alias_win32].into_iter().enumerate() {
            count = 3;
            buf.fill(0xF1);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(h, &id1, &mut count, buf.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(count, 1);
            assert_eq!(read_u32_le(&buf, 0), 2);
            assert_eq!(read_u32_le(&buf, 4), 0);
            let h_real = read_handle_le(&buf, 8);
            assert!(!h_real.is_null());
            assert_ne!(h_real, h_res1);
            assert_eq!(
                handles::get(h_real).unwrap().type_name(),
                "DxgkSharedResource"
            );
            assert_eq!(&buf[16..STRIDE], &meta1);
            assert!(buf[STRIDE..STRIDE * 3].iter().all(|&b| b == 0));
            assert!(buf[STRIDE * 3..].iter().all(|&b| b == 0xF1));
            minted[idx] = h_real;

            region.fill(0xCC);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h, &id1, buf.as_ptr(), region.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_full_dirty_region(&region);
        }
        assert_ne!(minted[0], minted[1]);
        assert_ne!(minted[1], minted[2]);
        assert_ne!(minted[0], minted[2]);

        // Out-of-range realization index in DirtyRegion returns STATUS_NOT_FOUND and zeros output.
        for bad_index in [1u32, u32::MAX] {
            let mut bad_rec = [0u8; STRIDE];
            bad_rec[4..8].copy_from_slice(&bad_index.to_le_bytes());
            region.fill(0xEE);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, bad_rec.as_ptr(), region.as_mut_ptr()),
                STATUS_NOT_FOUND
            );
            assert_zero_region(&region);
        }

        // Closing extra minted handles leaves the kept realization handle live.
        let h_real_kept = minted[0];
        assert_eq!(CloseHandle(minted[1]), TRUE);
        assert_eq!(CloseHandle(minted[2]), TRUE);
        assert!(handles::get(minted[1]).is_none());
        assert!(handles::get(h_real_kept).is_some());

        // UnBind(keep_history=1): inactive id1 remains accessible by exact ID (not 0).
        assert_eq!(NtUnBindCompositionSurface(h_alias_dcomp, 1), STATUS_SUCCESS);
        count = 1;
        buf.fill(0x77);
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id1, &mut count, buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);
        assert_eq!(read_u32_le(&buf, 0), 2);
        assert_eq!(&buf[16..STRIDE], &meta1);
        let h_real_inactive = read_handle_le(&buf, 8);
        assert_eq!(CloseHandle(h_real_inactive), TRUE);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, &id1, zero_rec.as_ptr(), region.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_full_dirty_region(&region);

        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &zero_id, &mut count, buf.as_mut_ptr()),
            STATUS_NOT_FOUND
        );

        // Re-bind #2 with keep_history=1: exact id1 and id2 return their own realization types and metadata.
        let in2 = build_buffer_info_with_metadata(h_res2, 4, 0x22, &meta2);
        let mut id2 = 0u64;
        assert_eq!(
            NtBindCompositionSurface(h_alias_win32, 1, 0, 0, in2.as_ptr(), &mut id2),
            STATUS_SUCCESS
        );
        assert_eq!(id2, 2);

        for (target_id, expected_kind, expected_meta) in [(id1, 2u32, &meta1), (id2, 4u32, &meta2)] {
            count = 1;
            buf.fill(0x33);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(
                    h_surf,
                    &target_id,
                    &mut count,
                    buf.as_mut_ptr(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(count, 1);
            assert_eq!(read_u32_le(&buf, 0), expected_kind);
            assert_eq!(read_u32_le(&buf, 4), 0);
            assert_eq!(&buf[16..STRIDE], expected_meta);
            let h_tmp = read_handle_le(&buf, 8);
            assert!(!h_tmp.is_null());
            assert_eq!(CloseHandle(h_tmp), TRUE);

            region.fill(0xCC);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(
                    h_surf,
                    &target_id,
                    zero_rec.as_ptr(),
                    region.as_mut_ptr(),
                ),
                STATUS_SUCCESS
            );
            assert_full_dirty_region(&region);
        }

        // Bind #3 with keep_history=0 drains inactive history (id1, id2 become stale).
        assert_eq!(NtUnBindCompositionSurface(h_surf, 1), STATUS_SUCCESS);
        let in3 = build_buffer_info_with_metadata(h_res2, 3, 0x33, &meta3);
        let mut id3 = 0u64;
        assert_eq!(
            NtBindCompositionSurface(h_surf, 0, 0, 0, in3.as_ptr(), &mut id3),
            STATUS_SUCCESS
        );
        assert_eq!(id3, 3);
        assert_eq!(Arc::strong_count(&res1_obj), 1);

        for stale_id in [id1, id2] {
            count = 1;
            buf.fill(0x44);
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(
                    h_surf,
                    &stale_id,
                    &mut count,
                    buf.as_mut_ptr(),
                ),
                STATUS_NOT_FOUND
            );
            assert!(buf.iter().all(|&b| b == 0x44));

            region.fill(0xAA);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(
                    h_surf,
                    &stale_id,
                    zero_rec.as_ptr(),
                    region.as_mut_ptr(),
                ),
                STATUS_NOT_FOUND
            );
            assert_zero_region(&region);
        }

        // Closing original and first alias keeps id3 accessible through the remaining alias.
        assert_eq!(CloseHandle(h_surf), TRUE);
        assert_eq!(CloseHandle(h_alias_dcomp), TRUE);
        count = 1;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_alias_win32, &id3, &mut count, buf.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_eq!(read_u32_le(&buf, 0), 3);
        assert_eq!(&buf[16..STRIDE], &meta3);
        assert_eq!(CloseHandle(read_handle_le(&buf, 8)), TRUE);

        // UnBind(keep_history=0) makes id3 stale as well; then retire the surface by closing the last alias.
        assert_eq!(NtUnBindCompositionSurface(h_alias_win32, 0), STATUS_SUCCESS);
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_alias_win32, &id3, &mut count, buf.as_mut_ptr()),
            STATUS_NOT_FOUND
        );
        region.fill(0xAA);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_alias_win32,
                &id3,
                zero_rec.as_ptr(),
                region.as_mut_ptr(),
            ),
            STATUS_NOT_FOUND
        );
        assert_zero_region(&region);
        assert_eq!(CloseHandle(h_alias_win32), TRUE);

        // Kept realization handle from id1 outlives source handle close, local resource destroy, unbind, and surface teardown.
        assert_eq!(
            handles::get(h_real_kept).unwrap().type_name(),
            "DxgkSharedResource"
        );
        let mut open_pkt = [0u8; 104];
        kmt::write(open_pkt.as_mut_ptr(), 0, dev);
        kmt::write(open_pkt.as_mut_ptr(), 8, h_real_kept);
        assert_eq!(
            kmt::NtGdiDdDDIQueryResourceInfoFromNtHandle(open_pkt.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_eq!(kmt::read::<[u32; 4]>(open_pkt.as_ptr(), 24), [0, 0, 0, 1]);

        let mut alloc_info = [0u8; 80];
        kmt::write(open_pkt.as_mut_ptr(), 16, 1u32);
        kmt::write(open_pkt.as_mut_ptr(), 24, alloc_info.as_mut_ptr());
        kmt::write(open_pkt.as_mut_ptr(), 32, 0u32);
        kmt::write(open_pkt.as_mut_ptr(), 48, 0u32);
        kmt::write(open_pkt.as_mut_ptr(), 64, 0u32);
        assert_eq!(
            kmt::NtGdiDdDDIOpenResourceFromNtHandle(open_pkt.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let [opened_res, opened_mutex] = kmt::read::<[u32; 2]>(open_pkt.as_ptr(), 80);
        let opened_sync = kmt::read::<u32>(open_pkt.as_ptr(), 100);
        assert_ne!(opened_res, 0);
        assert_eq!(opened_mutex, 0);
        assert_eq!(opened_sync, 0);

        kmt::write(dpkt.as_mut_ptr(), 0, [dev, opened_res]);
        assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);

        assert_eq!(CloseHandle(h_real_kept), TRUE);
        assert!(handles::get(h_real_kept).is_none());
        assert_eq!(
            kmt::NtGdiDdDDIQueryResourceInfoFromNtHandle(open_pkt.as_mut_ptr()),
            STATUS_INVALID_HANDLE
        );

        assert_eq!(CloseHandle(h_res2), TRUE);
        kmt::write(dpkt.as_mut_ptr(), 0, [dev, res2]);
        assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
        close_kmt_device(ad, dev);
    }
}

#[test]
fn read_only_surface_grants_and_foreign_handles() {
    unsafe {
        assert!(dconn::connected_peer().is_none());
        let Some((ad, dev)) = open_kmt_device() else {
            return;
        };
        let _conn = ConnGuard::connect();

        let mut page = AlignedPage([0u8; 4096]);
        let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());

        let mut h_ro: HANDLE = null_mut();
        let mut h_wo: HANDLE = null_mut();
        assert_eq!(
            composition::NtCreateCompositionSurfaceHandle(
                0,
                dcomp::COMPOSITIONOBJECT_READ,
                &mut h_ro,
            ),
            STATUS_SUCCESS
        );
        assert_eq!(
            dcomp::DCompositionCreateSurfaceHandle(
                dcomp::COMPOSITIONOBJECT_WRITE,
                null(),
                &mut h_wo,
            ),
            S_OK
        );

        let meta = sample_metadata(0x41);
        let bind_in = build_buffer_info_with_metadata(h_res, 2, 0x33, &meta);
        let mut wo_id = 0u64;
        assert_eq!(
            NtBindCompositionSurface(h_wo, 0, 0, 0, bind_in.as_ptr(), &mut wo_id),
            STATUS_SUCCESS
        );
        assert_eq!(wo_id, 1);

        let mut count = 1u32;
        let mut info = [0xAAu8; STRIDE];
        let zero_rec = [0u8; STRIDE];
        let mut region = [0xEEu8; DIRTY_REGION_SIZE];

        // Read-only surface grant passes COMPOSITIONOBJECT_READ check (returns STATUS_NOT_FOUND, not STATUS_ACCESS_DENIED).
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_ro, &wo_id, &mut count, info.as_mut_ptr()),
            STATUS_NOT_FOUND
        );
        assert_eq!(count, 1);
        assert!(info.iter().all(|&b| b == 0xAA));

        region.fill(0xEE);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_ro, &wo_id, zero_rec.as_ptr(), region.as_mut_ptr()),
            STATUS_NOT_FOUND
        );
        assert_zero_region(&region);

        // Write-only surface grant lacks COMPOSITIONOBJECT_READ and is denied even when bound.
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_wo, &wo_id, &mut count, info.as_mut_ptr()),
            STATUS_ACCESS_DENIED
        );
        assert_eq!(count, 1);
        assert!(info.iter().all(|&b| b == 0xAA));

        region.fill(0xEE);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_wo, &wo_id, zero_rec.as_ptr(), region.as_mut_ptr()),
            STATUS_ACCESS_DENIED
        );
        assert_zero_region(&region);

        // Foreign and invalid/pseudo handles.
        let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
        assert!(!ev.is_null());
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(ev, &wo_id, &mut count, info.as_mut_ptr()),
            STATUS_OBJECT_TYPE_MISMATCH
        );
        region.fill(0xEE);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(ev, &wo_id, zero_rec.as_ptr(), region.as_mut_ptr()),
            STATUS_OBJECT_TYPE_MISMATCH
        );
        assert_zero_region(&region);

        for bad_h in [null_mut(), handles::CURRENT_PROCESS, handles::CURRENT_THREAD] {
            assert_eq!(
                NtOpenCompositionSurfaceRealizationInfo(bad_h, &wo_id, &mut count, info.as_mut_ptr()),
                STATUS_INVALID_HANDLE
            );
            region.fill(0xEE);
            assert_eq!(
                NtOpenCompositionSurfaceDirtyRegion(bad_h, &wo_id, zero_rec.as_ptr(), region.as_mut_ptr()),
                STATUS_INVALID_HANDLE
            );
            assert_zero_region(&region);
        }

        assert_eq!(CloseHandle(ev), TRUE);
        assert_eq!(CloseHandle(h_wo), TRUE);
        assert_eq!(CloseHandle(h_ro), TRUE);
        assert_eq!(CloseHandle(h_res), TRUE);

        let mut dpkt = [0u8; 24];
        kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
        assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
        close_kmt_device(ad, dev);
    }
}

#[test]
fn checked_copyout_unaligned_guard_pages_and_buffer_aliasing() {
    unsafe {
        assert!(dconn::connected_peer().is_none());
        let Some((ad, dev)) = open_kmt_device() else {
            return;
        };
        let _conn = ConnGuard::connect();

        let mut page = AlignedPage([0u8; 4096]);
        let (res, h_res) = make_shared_resource(dev, page.0.as_mut_ptr());

        let mut h_surf: HANDLE = null_mut();
        assert_eq!(
            composition::NtCreateCompositionSurfaceHandle(
                0,
                dcomp::COMPOSITIONOBJECT_ALL_ACCESS,
                &mut h_surf,
            ),
            STATUS_SUCCESS
        );

        let meta = sample_metadata(0x63);
        let bind_in = build_buffer_info_with_metadata(h_res, 3, 0x77, &meta);
        let mut id = 0u64;
        assert_eq!(
            NtBindCompositionSurface(h_surf, 0, 0, 0, bind_in.as_ptr(), &mut id),
            STATUS_SUCCESS
        );
        assert_eq!(id, 1);

        let guard_pair = VirtualAlloc(
            null_mut(),
            PAGE_STRIDE * 2,
            MEM_COMMIT_RESERVE,
            PAGE_READWRITE,
        ) as *mut u8;
        assert!(!guard_pair.is_null());
        let mut old_prot = 0u32;
        assert_eq!(
            VirtualProtect(
                guard_pair.add(PAGE_STRIDE).cast(),
                PAGE_STRIDE,
                PAGE_NOACCESS,
                &mut old_prot,
            ),
            TRUE
        );
        let noaccess = guard_pair.add(PAGE_STRIDE);

        let ro_page = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE)
            as *mut u8;
        assert!(!ro_page.is_null());
        assert_eq!(
            VirtualProtect(ro_page.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
            TRUE
        );

        // Size query (capacity == 0) does not validate or write info.
        let mut count = 0u32;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, &mut count, noaccess),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);
        count = 0;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, &mut count, ro_page),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);

        // Unwritable or straddling info fails with STATUS_ACCESS_VIOLATION without modifying count.
        count = 1;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, &mut count, ro_page),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(count, 1);
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                &id,
                &mut count,
                guard_pair.add(PAGE_STRIDE - 0x10),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(count, 1);

        // Whole input capacity (2 * STRIDE) is checked; fitting only 1 record before PAGE_NOACCESS still faults.
        count = 2;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                &id,
                &mut count,
                guard_pair.add(PAGE_STRIDE - STRIDE),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(count, 2);

        // Overlapping count and info outputs are rejected cleanly without mutating guest memory.
        let mut overlap = [0xAAu8; STRIDE];
        overlap[..4].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                &id,
                overlap.as_mut_ptr().cast(),
                overlap.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(read_u32_le(&overlap, 0), 1);
        assert!(overlap[4..].iter().all(|&b| b == 0xAA));

        let mut overlap_mid = [0xBBu8; STRIDE];
        overlap_mid[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                &id,
                overlap_mid.as_mut_ptr().add(4).cast(),
                overlap_mid.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert!(overlap_mid[..4].iter().all(|&b| b == 0xBB));
        assert_eq!(read_u32_le(&overlap_mid, 4), 1);
        assert!(overlap_mid[8..].iter().all(|&b| b == 0xBB));

        // Input-output aliasing: binding_id aliasing info, and binding_id aliasing count (low u32 == 1).
        let mut id_in_info = [0xCCu8; STRIDE];
        id_in_info[..8].copy_from_slice(&id.to_le_bytes());
        count = 1;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                id_in_info.as_ptr().cast(),
                &mut count,
                id_in_info.as_mut_ptr(),
            ),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);
        assert_eq!(read_u32_le(&id_in_info, 0), 3);
        assert_eq!(&id_in_info[16..STRIDE], &meta);
        assert_eq!(CloseHandle(read_handle_le(&id_in_info, 8)), TRUE);

        let mut id_as_count = id.to_le_bytes();
        let mut out_rec = [0u8; STRIDE];
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                id_as_count.as_ptr().cast(),
                id_as_count.as_mut_ptr().cast(),
                out_rec.as_mut_ptr(),
            ),
            STATUS_SUCCESS
        );
        assert_eq!(read_u32_le(&id_as_count, 0), 1);
        assert_eq!(read_u32_le(&out_rec, 0), 3);
        assert_eq!(&out_rec[16..STRIDE], &meta);
        assert_eq!(CloseHandle(read_handle_le(&out_rec, 8)), TRUE);

        // Unaligned (odd +1 offset) inputs and outputs preserve surrounding sentinel guard bytes.
        let mut u_id = [0x6Bu8; 10];
        u_id[1..9].copy_from_slice(&id.to_le_bytes());
        let mut u_count = [0x5Au8; 6];
        u_count[1..5].copy_from_slice(&2u32.to_le_bytes());
        let mut u_info = [0x7Cu8; STRIDE * 2 + 2];
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(
                h_surf,
                u_id.as_ptr().add(1).cast(),
                u_count.as_mut_ptr().add(1).cast(),
                u_info.as_mut_ptr().add(1),
            ),
            STATUS_SUCCESS
        );
        assert_eq!((u_count[0], u_count[5]), (0x5A, 0x5A));
        assert_eq!(read_u32_le(&u_count[1..], 0), 1);
        assert_eq!((u_info[0], u_info[STRIDE * 2 + 1]), (0x7C, 0x7C));
        assert_eq!(read_u32_le(&u_info[1..], 0), 3);
        assert_eq!(read_u32_le(&u_info[1..], 4), 0);
        assert_eq!(&u_info[1 + 16..1 + STRIDE], &meta);
        assert!(u_info[1 + STRIDE..1 + STRIDE * 2].iter().all(|&b| b == 0));
        let u_handle = read_handle_le(&u_info[1..], 8);
        assert!(!u_handle.is_null());

        let mut u_region = [0x8Du8; DIRTY_REGION_SIZE + 2];
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                u_id.as_ptr().add(1).cast(),
                u_info.as_ptr().add(1),
                u_region.as_mut_ptr().add(1),
            ),
            STATUS_SUCCESS
        );
        assert_eq!((u_region[0], u_region[DIRTY_REGION_SIZE + 1]), (0x8D, 0x8D));
        assert_full_dirty_region(&u_region[1..1 + DIRTY_REGION_SIZE]);
        assert_eq!(CloseHandle(u_handle), TRUE);

        // Input-output aliasing in DirtyRegion: binding_id and record inside the region output buffer.
        let mut aliased_region = [0xEEu8; DIRTY_REGION_SIZE];
        aliased_region[..STRIDE].copy_from_slice(&out_rec);
        aliased_region[STRIDE..STRIDE + 8].copy_from_slice(&id.to_le_bytes());
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                aliased_region.as_ptr().add(STRIDE).cast(),
                aliased_region.as_ptr(),
                aliased_region.as_mut_ptr(),
            ),
            STATUS_SUCCESS
        );
        assert_full_dirty_region(&aliased_region);

        // Boundary-exact reads and writes right before PAGE_NOACCESS (each pointer tested separately).
        let edge_id = guard_pair.add(PAGE_STRIDE - 8);
        std::ptr::copy_nonoverlapping(id.to_le_bytes().as_ptr(), edge_id, 8);
        count = 1;
        out_rec.fill(0x11);
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, edge_id.cast(), &mut count, out_rec.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_eq!(read_u32_le(&out_rec, 0), 3);
        assert_eq!(CloseHandle(read_handle_le(&out_rec, 8)), TRUE);

        let edge_count = guard_pair.add(PAGE_STRIDE - 4);
        std::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), edge_count, 4);
        out_rec.fill(0x22);
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, edge_count.cast(), out_rec.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let mut edge_count_out = [0u8; 4];
        std::ptr::copy_nonoverlapping(edge_count, edge_count_out.as_mut_ptr(), 4);
        assert_eq!(u32::from_le_bytes(edge_count_out), 1);
        assert_eq!(CloseHandle(read_handle_le(&out_rec, 8)), TRUE);

        let edge_info = guard_pair.add(PAGE_STRIDE - STRIDE * 2);
        std::ptr::write_bytes(edge_info, 0x99, STRIDE * 2);
        count = 2;
        assert_eq!(
            NtOpenCompositionSurfaceRealizationInfo(h_surf, &id, &mut count, edge_info),
            STATUS_SUCCESS
        );
        assert_eq!(count, 1);
        let mut edge_info_copy = [0u8; STRIDE * 2];
        std::ptr::copy_nonoverlapping(edge_info, edge_info_copy.as_mut_ptr(), STRIDE * 2);
        assert_eq!(read_u32_le(&edge_info_copy, 0), 3);
        assert_eq!(&edge_info_copy[16..STRIDE], &meta);
        assert!(edge_info_copy[STRIDE..].iter().all(|&b| b == 0));
        assert_eq!(CloseHandle(read_handle_le(&edge_info_copy, 8)), TRUE);

        let mut region = [0xAAu8; DIRTY_REGION_SIZE];
        std::ptr::copy_nonoverlapping(id.to_le_bytes().as_ptr(), edge_id, 8);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, edge_id.cast(), out_rec.as_ptr(), region.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_full_dirty_region(&region);

        let edge_rec = guard_pair.add(PAGE_STRIDE - STRIDE);
        std::ptr::copy_nonoverlapping(out_rec.as_ptr(), edge_rec, STRIDE);
        region.fill(0xAA);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, &id, edge_rec, region.as_mut_ptr()),
            STATUS_SUCCESS
        );
        assert_full_dirty_region(&region);

        let edge_region = guard_pair.add(PAGE_STRIDE - DIRTY_REGION_SIZE);
        std::ptr::write_bytes(edge_region, 0xAA, DIRTY_REGION_SIZE);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, &id, out_rec.as_ptr(), edge_region),
            STATUS_SUCCESS
        );
        let mut edge_region_copy = [0u8; DIRTY_REGION_SIZE];
        std::ptr::copy_nonoverlapping(edge_region, edge_region_copy.as_mut_ptr(), DIRTY_REGION_SIZE);
        assert_full_dirty_region(&edge_region_copy);

        // DirtyRegion output/input fault checks on a bound surface.
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(h_surf, &id, out_rec.as_ptr(), ro_page),
            STATUS_ACCESS_VIOLATION
        );
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                &id,
                out_rec.as_ptr(),
                guard_pair.add(PAGE_STRIDE - 0x50),
            ),
            STATUS_ACCESS_VIOLATION
        );
        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                guard_pair.add(PAGE_STRIDE - 4).cast(),
                out_rec.as_ptr(),
                region.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_zero_region(&region);

        region.fill(0xCC);
        assert_eq!(
            NtOpenCompositionSurfaceDirtyRegion(
                h_surf,
                &id,
                guard_pair.add(PAGE_STRIDE - 0x10),
                region.as_mut_ptr(),
            ),
            STATUS_ACCESS_VIOLATION
        );
        assert_zero_region(&region);

        assert_eq!(CloseHandle(h_surf), TRUE);
        assert_eq!(CloseHandle(h_res), TRUE);
        assert_eq!(VirtualFree(ro_page.cast(), 0, MEM_RELEASE), TRUE);
        assert_eq!(VirtualFree(guard_pair.cast(), 0, MEM_RELEASE), TRUE);

        let mut dpkt = [0u8; 24];
        kmt::write(dpkt.as_mut_ptr(), 0, [dev, res]);
        assert_eq!(kmt::NtGdiDdDDIDestroyAllocation2(dpkt.as_ptr()), STATUS_SUCCESS);
        close_kmt_device(ad, dev);
    }
}
