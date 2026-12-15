//! Guest-local WDDM FSE-block state, NT bundle objects, and resource present
//! private-driver-data queries for `win32u.dll`.
//!
//! # Exports (5)
//! - `NtGdiDdDDISetFSEBlock` (`D3DKMT_SETFSEBLOCK`, 20 B)
//! - `NtGdiDdDDIQueryFSEBlock` (`D3DKMT_QUERYFSEBLOCK`, 20 B)
//! - `NtGdiDdDDICreateBundleObject` (`D3DKMT_CREATEBUNDLEOBJECT`, 48 B)
//! - `NtGdiDdDDIExtractBundleObject` (`D3DKMT_EXTRACTBUNDLEOBJECT`, 32 B)
//! - `NtGdiDdDDIGetResourcePresentPrivateDriverData`
//!   (`D3DDDI_GETRESOURCEPRESENTPRIVATEDRIVERDATA`, 16 B)
//!
//! # Primary references
//! - Microsoft WDK 10.0.16299.0 `km/d3dkmthk.h` (`D3DKMT_SETFSEBLOCK`,
//!   `D3DKMT_SETFSEBLOCKFLAGS`, `D3DKMT_QUERYFSEBLOCK`,
//!   `D3DKMT_QUERYFSEBLOCKFLAGS`, `D3DKMT_CREATEBUNDLEOBJECT`,
//!   `D3DKMT_EXTRACTBUNDLEOBJECT`), modern WDK `d3dkmthk.h`
//!   (`D3DKMT_MAX_BUNDLE_OBJECTS_PER_HANDLE = 16`, FSE block, and
//!   `D3DKMTGetResourcePresentPrivateDriverData`), and `shared/d3dukmdt.h`
//!   (`D3DDDI_GETRESOURCEPRESENTPRIVATEDRIVERDATA`).
//! - Microsoft Learn WDK DDI documentation (`MicrosoftDocs/windows-driver-docs-ddi`).
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for export names.
//!
//! # Documented limits
//! - `NtGdiDdDDISetFSEBlock` and `NtGdiDdDDIQueryFSEBlock` track per-process
//!   FSE-block state keyed by `(AdapterLuid, guest monitor ID)` against live
//!   guest adapters and VidPN sources; they do not modify host macOS display
//!   fullscreen policy or cross-process compositor state.
//! - `NtGdiDdDDICreateBundleObject` and `NtGdiDdDDIExtractBundleObject` bundle
//!   1..=16 process-local NT-sharable guest KMT resources and synchronization
//!   objects (`kmt::share::Shared`) inside a `DxgkSharedBundleObject` kernel
//!   handle; extracted handles work with `NtGdiDdDDIOpenResourceFromNtHandle`,
//!   `NtGdiDdDDIQueryResourceInfoFromNtHandle`,
//!   `NtGdiDdDDIOpenSyncObjectFromNtHandle{,2}`, and
//!   `NtGdiDdDDIGetSharedResourceAdapterLuid`. No cross-process handle
//!   marshaling or custom ACL/QoS descriptors are supported.
//! - `NtGdiDdDDIGetResourcePresentPrivateDriverData` validates the packet,
//!   writable output buffer, live guest resource handle, and owning device
//!   state; because guest KMT `NtGdiDdDDIPresent` only executes `ColorFill`
//!   without driver-private present payloads, live resources report
//!   `PrivateDriverDataSize = 0`.
//! - Undocumented/unverified `dxgkrnl` syscalls without public WDK/PHNT ABI
//!   (`NtGdiDdDDISetProcessDeviceRemovalSupport`,
//!   `NtGdiDdDDI{Get,Set}ProcessSchedulingPriorityBand`,
//!   `NtGdiDdDDI{Get,Set}MemoryBudgetTarget`,
//!   `NtGdiDdDDI{Get,Set}YieldPercentage`,
//!   `NtGdiDdDDI{Cache,GetCached}HybridQueryValue`,
//!   `NtGdiDdDDIOpenBundleObjectNtHandleFromName`) and hardware/DRM/DWM
//!   syscalls (`SetStablePowerState`, `SetStereoEnabled`,
//!   `SetSyncRefreshCountWaitTarget`, physical `GetScanLine`, `QueryClockCalibration`,
//!   `ProtectedSession*`, overlays, MPO present, output duplication, Miracast,
//!   DirectDisplay, DWM present channels) remain intentionally unimplemented.

use super::*;
use crate::handles::{self, KObject};
use crate::misc::win32u::ObjectAttributes;
use std::any::Any;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const TYPE_MISMATCH: NTSTATUS = 0xc000_0024u32 as i32;
const NAME_COLLISION: NTSTATUS = 0xc000_0035u32 as i32;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const STANDARD_RIGHTS_ALL: u32 = 0x001f_0000;

// WDK d3dkmthk.h / d3dukmdt.h x64 packet sizes and limits.
const FSE_BLOCK_PACKET_SIZE: usize = 20;
const CREATE_BUNDLE_SIZE: usize = 48;
const EXTRACT_BUNDLE_SIZE: usize = 32;
const PRESENT_PRIVATE_DATA_SIZE: usize = 16;
const MAX_BUNDLE_OBJECTS: usize = 16; // D3DKMT_MAX_BUNDLE_OBJECTS_PER_HANDLE
const MAX_PRIVATE_DRIVER_DATA: usize = 64 * 1024 * 1024;

fn fse_blocks() -> MutexGuard<'static, HashSet<(u64, u32)>> {
    static BLOCKS: OnceLock<Mutex<HashSet<(u64, u32)>>> = OnceLock::new();
    BLOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn update_owners(luid: u64, device: u32, updates: &[(u32, u32)]) -> Result {
    let blocked = fse_blocks();
    if updates
        .iter()
        .any(|&(id, mode)| matches!(mode, 2 | 4) && blocked.contains(&(luid, id)))
    {
        return Err(0xc01e_0342u32 as i32); // STATUS_GRAPHICS_VIDPN_SOURCE_IN_USE
    }
    dxgi::update_kmt_owners(device, updates)
}

fn resolve_fse_target(luid_in: u64, h_adapter: u32, source: u32) -> Result<(u64, u32)> {
    let luid = if h_adapter != 0 {
        let resolved = adapter::current_luid(h_adapter)?;
        if luid_in != 0 && luid_in != resolved {
            return Err(INVALID);
        }
        resolved
    } else {
        if luid_in == 0 {
            return Err(INVALID);
        }
        let current = dxgi::adapter_luid();
        if current == 0 {
            return Err(REMOVED);
        }
        if luid_in != current {
            return Err(INVALID);
        }
        current
    };
    let outputs = crate::macos::display::monitors();
    let monitor = outputs.get(source as usize).ok_or(INVALID_SOURCE)?;
    Ok((luid, monitor.id))
}

unsafe fn set_fse_block(p: *const u8) -> Result {
    // D3DKMT_SETFSEBLOCK (x64): 20 bytes (4-byte aligned).
    // AdapterLuid(0:LUID), hAdapter(8:u32), VidPnSourceId(12:u32), Flags(16:u32).
    packet(p, FSE_BLOCK_PACKET_SIZE, false)?;
    let luid_in = read::<u64>(p, 0);
    let [h_adapter, source, flags] = read::<[u32; 3]>(p, 8);
    if flags & !1 != 0 {
        return Err(INVALID);
    }
    let key = resolve_fse_target(luid_in, h_adapter, source)?;
    let mut blocks = fse_blocks();
    if flags & 1 != 0 {
        blocks.try_reserve(1).map_err(|_| NO_MEMORY)?;
        blocks.insert(key);
    } else {
        blocks.remove(&key);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDISetFSEBlock(p: *const u8) -> NTSTATUS {
    status(set_fse_block(p))
}

unsafe fn query_fse_block(p: *mut u8) -> Result {
    // D3DKMT_QUERYFSEBLOCK (x64): 20 bytes (4-byte aligned).
    // AdapterLuid(0:LUID), hAdapter(8:u32), VidPnSourceId(12:u32), Flags(16:u32).
    packet(p, FSE_BLOCK_PACKET_SIZE, true)?;
    let luid_in = read::<u64>(p, 0);
    let [h_adapter, source] = read::<[u32; 2]>(p, 8);
    let key = resolve_fse_target(luid_in, h_adapter, source)?;
    let blocked = fse_blocks().contains(&key);
    write(p, 16, u32::from(blocked));
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIQueryFSEBlock(p: *mut u8) -> NTSTATUS {
    status(query_fse_block(p))
}

struct BundleItem {
    shared: Arc<share::Shared>,
    handle_flags: u32,
}

struct BundleObject {
    items: Vec<BundleItem>,
    name: Option<String>,
    open: AtomicUsize,
    access: u32,
}

impl Drop for BundleObject {
    fn drop(&mut self) {
        for item in &self.items {
            item.shared.on_handle_close();
        }
    }
}

impl KObject for BundleObject {
    fn type_name(&self) -> &'static str {
        "DxgkSharedBundleObject"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_handle_open(&self) {
        self.open.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        if self.open.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(name) = &self.name {
                handles::unregister_named_object(
                    name,
                    self as *const Self as *const (),
                    &self.open,
                );
            }
        }
    }

    fn has_open_handles(&self) -> bool {
        self.open.load(Ordering::Acquire) != 0
    }
}

fn bundle_handle_flags(attributes: u32) -> u32 {
    if attributes & 2 != 0 {
        handles::HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

unsafe fn create_bundle_object(p: *mut u8) -> Result {
    // D3DKMT_CREATEBUNDLEOBJECT (x64): 48 bytes.
    // cObjects(0:u32), phObjects(8:*const u32), ppObjectAttributes(16:*const *const OA),
    // pBundleObjectAttributes(24:*const OA), dwBundleDesiredAccess(32:u32),
    // hNtBundleHandle(40:HANDLE).
    packet(p, CREATE_BUNDLE_SIZE, true)?;
    let count = read::<u32>(p, 0) as usize;
    if count == 0 || count > MAX_BUNDLE_OBJECTS {
        return Err(INVALID);
    }
    let objects_ptr = read::<*const u32>(p, 8);
    let item_attrs_ptr = read::<*const *const ObjectAttributes>(p, 16);
    let bundle_attrs = read::<*const ObjectAttributes>(p, 24);
    let bundle_access = read::<u32>(p, 32);

    packet(objects_ptr.cast(), count * 4, false)?;
    if !item_attrs_ptr.is_null() {
        packet(item_attrs_ptr.cast(), count * 8, false)?;
    }
    if bundle_access == 0 {
        return Err(ACCESS_DENIED);
    }

    let (bundle_flags, bundle_name) = crate::ntdll::kmt_attributes(bundle_attrs.cast())?;
    if bundle_flags & !0x42 != 0 {
        return Err(unsupported("bundle object creation flags"));
    }

    let mut inputs = Vec::new();
    let mut seen_names: Vec<String> = Vec::new();
    inputs.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    if let Some(ref bn) = bundle_name {
        seen_names.try_reserve(1).map_err(|_| NO_MEMORY)?;
        seen_names.push(bn.clone());
    }
    for i in 0..count {
        let attr_ptr = if item_attrs_ptr.is_null() {
            std::ptr::null()
        } else {
            item_attrs_ptr.add(i).read_unaligned()
        };
        let (flags, name) = crate::ntdll::kmt_attributes(attr_ptr.cast())?;
        if flags & !0x42 != 0 {
            return Err(unsupported("bundle item object creation flags"));
        }
        if let Some(ref n) = name {
            if seen_names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(n))
            {
                return Err(NAME_COLLISION);
            }
            seen_names.try_reserve(1).map_err(|_| NO_MEMORY)?;
            seen_names.push(n.clone());
        }
        inputs.push((objects_ptr.add(i).read_unaligned(), name, flags));
    }

    // Never publish a temporary handle or reread a guest pointer after
    // validation. A failed batch drops its private Arcs before publication.
    let mut items = Vec::new();
    items.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    {
        let table = registry();
        for (token, name, flags) in inputs {
            items.push(BundleItem {
                shared: share::Shared::bundle_member(&table, token, name, bundle_access)?,
                handle_flags: bundle_handle_flags(flags),
            });
        }
    }

    let bundle = Arc::new(BundleObject {
        items,
        name: bundle_name.clone(),
        open: AtomicUsize::new(0),
        access: bundle_access | STANDARD_RIGHTS_ALL,
    });

    let handle = if !seen_names.is_empty() {
        // Declare the guard after the bundle so even an error releases
        // the namespace before BundleObject::drop unregisters its members.
        let mut map = crate::thread::defer_lock(handles::named_objects());
        if map.iter().any(|(name, obj)| {
            obj.has_open_handles() && seen_names.iter().any(|n| n.eq_ignore_ascii_case(name))
        }) {
            return Err(NAME_COLLISION);
        }
        map.try_reserve(seen_names.len()).map_err(|_| NO_MEMORY)?;
        let h = handles::insert_with_flags(bundle.clone(), bundle_handle_flags(bundle_flags));
        for item in &bundle.items {
            if let Some(name) = item.shared.name() {
                map.insert(name.to_owned(), item.shared.clone());
            }
        }
        if let Some(name) = bundle_name {
            map.insert(name, bundle.clone());
        }
        h
    } else {
        handles::insert_with_flags(bundle, bundle_handle_flags(bundle_flags))
    };

    write(p, 40, handle);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateBundleObject(p: *mut u8) -> NTSTATUS {
    status(create_bundle_object(p))
}

unsafe fn extract_bundle_object(p: *mut u8) -> Result {
    // D3DKMT_EXTRACTBUNDLEOBJECT (x64): 32 bytes.
    // hNtBundleHandle(0:HANDLE), cObjects(8:u32), pdwDesiredAccess(16:*const u32),
    // phNtHandles(24:*mut HANDLE).
    packet(p, EXTRACT_BUNDLE_SIZE, false)?;
    let h_bundle = read::<HANDLE>(p, 0);
    let count = read::<u32>(p, 8) as usize;
    let access_ptr = read::<*const u32>(p, 16);
    let out_handles_ptr = read::<*mut HANDLE>(p, 24);

    if count == 0 || count > MAX_BUNDLE_OBJECTS {
        return Err(INVALID);
    }
    packet(access_ptr.cast(), count * 4, false)?;
    packet(out_handles_ptr.cast(), count * 8, true)?;
    if overlaps(p, EXTRACT_BUNDLE_SIZE, out_handles_ptr.cast(), count * 8)
        || overlaps(
            access_ptr.cast(),
            count * 4,
            out_handles_ptr.cast(),
            count * 8,
        )
    {
        return Err(INVALID);
    }

    let bundle = handles::get_as::<BundleObject>(h_bundle).ok_or_else(|| {
        if handles::get(h_bundle).is_some() {
            TYPE_MISMATCH
        } else {
            INVALID_HANDLE
        }
    })?;
    if count != bundle.items.len() {
        return Err(INVALID);
    }

    for i in 0..count {
        let desired = access_ptr.add(i).read_unaligned();
        if desired == 0 || desired & !(bundle.access | MAXIMUM_ALLOWED) != 0 {
            return Err(ACCESS_DENIED);
        }
        if bundle.items[i].shared.resource.is_some() {
            bundle.items[i].shared.resource()?;
        }
    }

    let mut out = Vec::new();
    out.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    for item in &bundle.items {
        let h = handles::insert_with_flags(item.shared.clone(), item.handle_flags);
        out.push(h);
    }
    for (i, h) in out.into_iter().enumerate() {
        out_handles_ptr.add(i).write_unaligned(h);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIExtractBundleObject(p: *mut u8) -> NTSTATUS {
    status(extract_bundle_object(p))
}

unsafe fn get_resource_present_private_driver_data(p: *mut u8) -> Result {
    // D3DDDI_GETRESOURCEPRESENTPRIVATEDRIVERDATA (x64): 16 bytes.
    // hResource(0:u32), PrivateDriverDataSize(4:u32), pPrivateDriverData(8:*mut u8).
    packet(p, PRESENT_PRIVATE_DATA_SIZE, true)?;
    let [h_resource, size] = read::<[u32; 2]>(p, 0);
    let data = read::<*mut u8>(p, 8);
    let size_usize = size as usize;
    if size_usize > MAX_PRIVATE_DRIVER_DATA {
        return Err(NO_MEMORY);
    }
    if size_usize != 0
        && (!guest::valid(data as usize, size_usize, true)
            || overlaps(p, PRESENT_PRIVATE_DATA_SIZE, data, size_usize))
    {
        return Err(INVALID);
    }
    let table = registry();
    let res = table.resources.get(&h_resource).ok_or(INVALID)?;
    table.device(res.device)?;
    // Guest KMT Present only executes ColorFill without driver-private present
    // payloads, so live resources carry zero bytes of present private data.
    write(p, 4, 0u32);
    if size == 0 {
        return Err(0xc000_0206u32 as i32); // STATUS_INVALID_BUFFER_SIZE
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetResourcePresentPrivateDriverData(p: *mut u8) -> NTSTATUS {
    status(get_resource_present_private_driver_data(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{ObjectAttributes, UnicodeString};
    use std::ptr::{null, null_mut};

    #[repr(C, align(4096))]
    struct Page([u8; 4096]);

    unsafe fn open_adapter() -> Option<(u32, u64)> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some((pkt[2], luid))
    }

    unsafe fn make_device(h_adapter: u32) -> u32 {
        let mut buf = [0u8; 64];
        write(buf.as_mut_ptr(), 0, h_adapter);
        assert_eq!(NtGdiDdDDICreateDevice(buf.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(buf.as_ptr(), 12)
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(device).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h_adapter).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_nt_resource(device: u32, page: *mut u8, nt: bool) -> (u32, u32) {
        let standard: [u64; 3] = [1, 4096, 0];
        let mut info = [0u8; 96];
        write(info.as_mut_ptr(), 8, page);
        let mut desc = [0u8; 72];
        let p = desc.as_mut_ptr();
        let flags: u32 = if nt {
            0x10000 | 0x20 | 1 | 2 | 0x40
        } else {
            0x10000 | 0x20 | 1
        };
        write(p, 0, device);
        write(p, 32, standard.as_ptr());
        write(p, 44, 1u32);
        write(p, 48, info.as_mut_ptr());
        write(p, 56, flags);
        assert_eq!(NtGdiDdDDICreateAllocation2(p), STATUS_SUCCESS);
        (read::<u32>(p, 4), read::<u32>(info.as_ptr(), 0))
    }

    unsafe fn make_nt_fence(device: u32, initial: u64, nt: bool) -> (u32, *const u64) {
        let mut desc = [0u8; 96];
        let p = desc.as_mut_ptr();
        write(p, 0, device);
        write(p, 8, 5u32); // D3DDDI_MONITORED_FENCE
        write(p, 16, initial);
        if nt {
            write(p, 12, 3u32); // Shared | NtSecuritySharing
        }
        assert_eq!(NtGdiDdDDICreateSynchronizationObject2(p), STATUS_SUCCESS);
        (read::<u32>(p, 88), read::<*const u64>(p, 24))
    }

    #[test]
    fn kmt_fse_block_roundtrip_and_validation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtGdiDdDDISetFSEBlock(null()), INVALID);
            assert_eq!(NtGdiDdDDIQueryFSEBlock(null_mut()), INVALID);

            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let monitor_count = crate::macos::display::monitors().len() as u32;

            // Unaligned 20-byte packet buffer with guard bytes.
            let mut raw = [0x5au8; 22];
            let p = raw.as_mut_ptr().add(1);

            // Both LUID and hAdapter zero -> INVALID.
            write(p, 0, 0u64);
            write(p, 8, [0u32, 0, 1]);
            assert_eq!(NtGdiDdDDISetFSEBlock(p), INVALID);
            assert_eq!(NtGdiDdDDIQueryFSEBlock(p), INVALID);

            // Bad hAdapter -> INVALID.
            write(p, 0, luid);
            write(p, 8, [0xdead_beefu32, 0, 1]);
            assert_eq!(NtGdiDdDDISetFSEBlock(p), INVALID);

            // Mismatched LUID vs hAdapter -> INVALID.
            write(p, 0, luid ^ 1);
            write(p, 8, [h_adapter, 0, 1]);
            assert_eq!(NtGdiDdDDISetFSEBlock(p), INVALID);
            assert_eq!(NtGdiDdDDIQueryFSEBlock(p), INVALID);

            // Reserved flag bits -> INVALID.
            write(p, 0, luid);
            write(p, 8, [h_adapter, 0, 2]);
            assert_eq!(NtGdiDdDDISetFSEBlock(p), INVALID);

            // Out-of-range VidPnSourceId -> INVALID_SOURCE.
            write(p, 0, luid);
            write(p, 8, [h_adapter, monitor_count.saturating_add(4), 1]);
            assert_eq!(NtGdiDdDDISetFSEBlock(p), INVALID_SOURCE);
            assert_eq!(NtGdiDdDDIQueryFSEBlock(p), INVALID_SOURCE);

            if monitor_count > 0 {
                // Clear initial state, query via LUID-only (hAdapter == 0), set via hAdapter-only (LUID == 0).
                write(p, 0, luid);
                write(p, 8, [0u32, 0, 0]);
                assert_eq!(NtGdiDdDDISetFSEBlock(p), STATUS_SUCCESS);

                write(p, 16, 0xaaaa_aaaau32);
                assert_eq!(NtGdiDdDDIQueryFSEBlock(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 16), 0);

                // Enable block via hAdapter with zero AdapterLuid.
                write(p, 0, 0u64);
                write(p, 8, [h_adapter, 0, 1]);
                assert_eq!(NtGdiDdDDISetFSEBlock(p), STATUS_SUCCESS);

                // Query via LUID + hAdapter -> Blocked == 1, Reserved == 0.
                write(p, 0, luid);
                write(p, 8, [h_adapter, 0, 0xffff_fffeu32]);
                assert_eq!(NtGdiDdDDIQueryFSEBlock(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 16), 1);
                let device = make_device(h_adapter);
                let source = 0u32;
                let exclusive = 2u32;
                let mut owner = [0u8; 32];
                write(owner.as_mut_ptr(), 0, device);
                write(owner.as_mut_ptr(), 8, &exclusive as *const u32);
                write(owner.as_mut_ptr(), 16, &source as *const u32);
                write(owner.as_mut_ptr(), 24, 1u32);
                assert_eq!(
                    NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                    0xc01e_0342u32 as i32
                );

                // Unblock and verify state clears.
                write(p, 0, luid);
                write(p, 8, [0u32, 0, 0]);
                assert_eq!(NtGdiDdDDISetFSEBlock(p), STATUS_SUCCESS);
                assert_eq!(NtGdiDdDDIQueryFSEBlock(p), STATUS_SUCCESS);
                assert_eq!(read::<u32>(p, 16), 0);
                assert_eq!(
                    NtGdiDdDDISetVidPnSourceOwner(owner.as_ptr()),
                    STATUS_SUCCESS
                );
                destroy_device(device);
            }

            assert_eq!((raw[0], raw[21]), (0x5a, 0x5a));
            close_adapter(h_adapter);
        }
    }

    #[test]
    fn kmt_bundle_object_create_extract_and_name_lifecycle() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtGdiDdDDICreateBundleObject(null_mut()), INVALID);
            assert_eq!(NtGdiDdDDIExtractBundleObject(null_mut()), INVALID);

            let Some((h_adapter, luid)) = open_adapter() else {
                return;
            };
            let dev = make_device(h_adapter);
            let mut page = Page([0x33u8; 4096]);
            let (res_nt, _) = make_nt_resource(dev, page.0.as_mut_ptr(), true);
            let (res_private, _) = make_nt_resource(dev, page.0.as_mut_ptr(), false);
            let (sync_nt, cpu_va) = make_nt_fence(dev, 19, true);
            let (sync_private, _) = make_nt_fence(dev, 5, false);

            // Non-NT-sharable objects are rejected atomically.
            let bad_objs = [res_nt, res_private];
            let mut create_raw = [0xeeu8; 50];
            let cp = create_raw.as_mut_ptr().add(1);
            write(cp, 0, 2u32);
            write(cp, 8, bad_objs.as_ptr());
            write(cp, 16, null::<*const ObjectAttributes>());
            write(cp, 24, null::<ObjectAttributes>());
            write(cp, 32, 1u32);
            write(cp, 40, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), INVALID);
            assert!(read::<HANDLE>(cp, 40).is_null());

            let bad_sync = [res_nt, sync_private];
            write(cp, 8, bad_sync.as_ptr());
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), INVALID);

            // Zero access -> ACCESS_DENIED; zero count / >16 -> INVALID.
            let good_objs = [res_nt, sync_nt];
            write(cp, 8, good_objs.as_ptr());
            write(cp, 32, 0u32);
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), ACCESS_DENIED);
            write(cp, 32, 1u32);
            write(cp, 0, 0u32);
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), INVALID);
            write(cp, 0, 17u32);
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), INVALID);

            // Named bundle + one named item + one unnamed item.
            let mut bundle_utf16: Vec<u16> = r"\BaseNamedObjects\Win32uTestKmtBundle"
                .encode_utf16()
                .collect();
            let bundle_us = UnicodeString {
                length: (bundle_utf16.len() * 2) as u16,
                maximum_length: (bundle_utf16.len() * 2) as u16,
                _pad: 0,
                buffer: bundle_utf16.as_mut_ptr(),
            };
            let bundle_oa = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: &bundle_us,
                attributes: 0x40,
                _pad2: 0,
                security: null(),
                qos: null(),
            };

            let mut item_utf16: Vec<u16> = r"\BaseNamedObjects\Win32uTestKmtBundleItem0"
                .encode_utf16()
                .collect();
            let item_us = UnicodeString {
                length: (item_utf16.len() * 2) as u16,
                maximum_length: (item_utf16.len() * 2) as u16,
                _pad: 0,
                buffer: item_utf16.as_mut_ptr(),
            };
            let item_oa = ObjectAttributes {
                length: 48,
                _pad: 0,
                root: 0,
                name: &item_us,
                attributes: 0x40,
                _pad2: 0,
                security: null(),
                qos: null(),
            };
            let item_oas: [*const ObjectAttributes; 2] = [&item_oa, null()];

            write(cp, 0, 2u32);
            write(cp, 8, good_objs.as_ptr());
            write(cp, 16, item_oas.as_ptr());
            write(cp, 24, &bundle_oa as *const ObjectAttributes);
            write(cp, 32, 1u32);
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), STATUS_SUCCESS);
            let h_bundle = read::<HANDLE>(cp, 40);
            assert!(!h_bundle.is_null());

            // Duplicate bundle name fails with NAME_COLLISION without leaking.
            write(cp, 40, null_mut::<std::ffi::c_void>());
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), NAME_COLLISION);
            assert!(read::<HANDLE>(cp, 40).is_null());

            // Wrong count / wrong handle / excessive access rejected atomically on extract.
            let mut extract_raw = [0x44u8; 34];
            let ep = extract_raw.as_mut_ptr().add(1);
            let mut out_handles: [HANDLE; 2] = [null_mut(), null_mut()];
            let bad_access = [1u32, 2u32];
            write(ep, 0, h_bundle);
            write(ep, 8, 1u32);
            write(ep, 16, bad_access.as_ptr());
            write(ep, 24, out_handles.as_mut_ptr());
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), INVALID);

            write(ep, 8, 2u32);
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), ACCESS_DENIED);
            assert!(out_handles[0].is_null() && out_handles[1].is_null());

            // Invalid handle and type mismatch.
            write(ep, 0, 0xdead_beefusize as HANDLE);
            let ok_access = [1u32, 1u32];
            write(ep, 16, ok_access.as_ptr());
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), INVALID_HANDLE);

            // Extract both NT handles cleanly.
            write(ep, 0, h_bundle);
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), STATUS_SUCCESS);
            let h_res_nt = out_handles[0];
            let h_sync_nt = out_handles[1];
            assert!(!h_res_nt.is_null() && !h_sync_nt.is_null() && h_res_nt != h_sync_nt);

            // Passing a non-bundle handle returns TYPE_MISMATCH.
            write(ep, 0, h_res_nt);
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), TYPE_MISMATCH);

            // Verify extracted resource NT handle works with GetSharedResourceAdapterLuid.
            let mut luid_pkt = [0u8; 24];
            write(luid_pkt.as_mut_ptr(), 8, h_res_nt);
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuid(luid_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u64>(luid_pkt.as_ptr(), 16), luid);

            // Verify extracted sync NT handle opens and observes the same fence value.
            // D3DKMT_OPENSYNCOBJECTFROMNTHANDLE2 (x64): hNtHandle(0), hDevice(8),
            // Flags(12), hSyncObject(16:out), FenceValueCPUVirtualAddress(24:out).
            let mut open_sync = [0u8; 88];
            write(open_sync.as_mut_ptr(), 0, h_sync_nt);
            write(open_sync.as_mut_ptr(), 8, dev);
            assert_eq!(
                NtGdiDdDDIOpenSyncObjectFromNtHandle2(open_sync.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let opened_sync = read::<u32>(open_sync.as_ptr(), 16);
            let opened_cpu = read::<*const u64>(open_sync.as_ptr(), 24);
            assert_ne!(opened_sync, 0);
            assert_eq!(opened_cpu.read_unaligned(), 19);
            assert_eq!(cpu_va.read_unaligned(), 19);

            // Verify named bundle item is discoverable via OpenNtHandleFromName while bundle lives.
            let mut open_name = [0u8; 24];
            write(open_name.as_mut_ptr(), 0, 1u32);
            write(
                open_name.as_mut_ptr(),
                8,
                &item_oa as *const ObjectAttributes,
            );
            assert_eq!(
                NtGdiDdDDIOpenNtHandleFromName(open_name.as_mut_ptr()),
                STATUS_SUCCESS
            );
            let h_named_open = read::<HANDLE>(open_name.as_ptr(), 16);
            assert!(!h_named_open.is_null());
            assert!(handles::close(h_named_open));

            // Disabling local open on the resource blocks future bundle extraction atomically.
            let mut cfg = [0u8; 32];
            write(cfg.as_mut_ptr(), 0, [dev, res_nt]);
            write(cfg.as_mut_ptr(), 8, 0u8);
            write(cfg.as_mut_ptr(), 16, crate::handles::CURRENT_PROCESS);
            write(cfg.as_mut_ptr(), 24, 0u8);
            assert_eq!(
                NtGdiDdDDIConfigureSharedResource(cfg.as_ptr()),
                STATUS_SUCCESS
            );
            let mut blocked_out: [HANDLE; 2] = [null_mut(), null_mut()];
            write(ep, 0, h_bundle);
            write(ep, 8, 2u32);
            write(ep, 16, ok_access.as_ptr());
            write(ep, 24, blocked_out.as_mut_ptr());
            assert_eq!(NtGdiDdDDIExtractBundleObject(ep), ACCESS_DENIED);
            assert!(blocked_out[0].is_null() && blocked_out[1].is_null());

            // Re-enable local open for subsequent cleanup checks.
            write(cfg.as_mut_ptr(), 24, 1u8);
            assert_eq!(
                NtGdiDdDDIConfigureSharedResource(cfg.as_ptr()),
                STATUS_SUCCESS
            );

            // Closing the bundle keeps extracted handles alive, and closing all
            // releases both the bundle name and the item name cleanly.
            assert!(handles::close(h_bundle));
            assert_eq!(
                NtGdiDdDDIGetSharedResourceAdapterLuid(luid_pkt.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert!(handles::close(h_res_nt));
            assert!(handles::close(h_sync_nt));

            // Item name is now unregistered.
            assert_eq!(
                NtGdiDdDDIOpenNtHandleFromName(open_name.as_mut_ptr()),
                0xc000_0034u32 as i32
            );

            // Re-creating the same named bundle now succeeds.
            write(cp, 0, 2u32);
            write(cp, 8, good_objs.as_ptr());
            write(cp, 16, item_oas.as_ptr());
            write(cp, 24, &bundle_oa as *const ObjectAttributes);
            write(cp, 32, 1u32);
            assert_eq!(NtGdiDdDDICreateBundleObject(cp), STATUS_SUCCESS);
            let h_bundle2 = read::<HANDLE>(cp, 40);
            assert!(handles::close(h_bundle2));

            assert_eq!((create_raw[0], create_raw[49]), (0xee, 0xee));
            assert_eq!((extract_raw[0], extract_raw[33]), (0x44, 0x44));

            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(opened_sync).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(sync_nt).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(sync_private).cast()),
                STATUS_SUCCESS
            );
            let drop_nt = [dev, res_nt, 0, 0, 0, 0];
            let drop_priv = [dev, res_private, 0, 0, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyAllocation2(drop_nt.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDdDDIDestroyAllocation2(drop_priv.as_ptr().cast()),
                STATUS_SUCCESS
            );
            destroy_device(dev);
            close_adapter(h_adapter);
        }
    }

    #[test]
    fn kmt_resource_present_private_driver_data_validation_and_device_removal() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(
                NtGdiDdDDIGetResourcePresentPrivateDriverData(null_mut()),
                INVALID
            );

            let Some((h_adapter, _)) = open_adapter() else {
                return;
            };
            let dev = make_device(h_adapter);
            let mut page = Page([0x11u8; 4096]);
            let (h_res, h_alloc) = make_nt_resource(dev, page.0.as_mut_ptr(), false);

            let mut raw = [0x99u8; 18];
            let p = raw.as_mut_ptr().add(1);
            let mut out_buf = [0x77u8; 32];

            // Zero / allocation-only handle rejected.
            write(p, 0, [0u32, 0]);
            write(p, 8, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), INVALID);
            write(p, 0, [h_alloc, 0]);
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), INVALID);

            // Non-zero size with NULL or overlapping buffer rejected.
            write(p, 0, [h_res, 16]);
            write(p, 8, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), INVALID);
            write(p, 8, p);
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), INVALID);

            // The WDK specifies STATUS_INVALID_BUFFER_SIZE on a size probe.
            write(p, 0, [h_res, 0]);
            write(p, 8, null_mut::<u8>());
            assert_eq!(
                NtGdiDdDDIGetResourcePresentPrivateDriverData(p),
                0xc000_0206u32 as i32
            );
            assert_eq!(read::<u32>(p, 4), 0);

            // Valid resource with non-empty writable buffer reports 0 bytes written.
            write(p, 0, [h_res, out_buf.len() as u32]);
            write(p, 8, out_buf.as_mut_ptr());
            assert_eq!(
                NtGdiDdDDIGetResourcePresentPrivateDriverData(p),
                STATUS_SUCCESS
            );
            assert_eq!(read::<u32>(p, 4), 0);
            assert_eq!(out_buf, [0x77u8; 32]);

            // Marking the owning device as error causes REMOVED.
            let reason = [dev, 0x8000_0006u32];
            assert_eq!(
                NtGdiDdDDIMarkDeviceAsError(reason.as_ptr().cast()),
                STATUS_SUCCESS
            );
            write(p, 0, [h_res, 0]);
            write(p, 8, null_mut::<u8>());
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), REMOVED);

            // Destroying the resource/device causes INVALID.
            let drop_res = [dev, h_res, 0, 0, 0, 0];
            assert_eq!(
                NtGdiDdDDIDestroyAllocation2(drop_res.as_ptr().cast()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiDdDDIGetResourcePresentPrivateDriverData(p), INVALID);

            assert_eq!((raw[0], raw[17]), (0x99, 0x99));
            destroy_device(dev);
            close_adapter(h_adapter);
        }
    }
}
