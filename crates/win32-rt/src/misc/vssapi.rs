// Ported from Wine 11.23 dlls/vssapi/ (LGPL-2.1-or-later)
//! `vssapi.dll`: Volume Shadow Copy Service (VSS) C and C++ (`CVssWriter`) APIs.
//!
//! Exports both standard C entry points (`CreateVssBackupComponentsInternal`,
//! `IsVolumeSnapshotted`, `ShouldBlockRevert`, `VssFreeSnapshotProperties`, etc.) and Win64
//! MSVC-mangled `CVssWriter` / `CreateVssBackupComponents` symbols via `EXTRA_EXPORTS`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::com::{read_guid, write_guid, write_null_out, Guid};
use crate::misc::ole32::CoTaskMemFree;
use crate::strings::read_wide_z_opt;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "??0CVssWriter@@QEAA@XZ",
        ptr: crate::Ptr(cvss_writer_ctor as *const ()),
    },
    crate::Export {
        name: "??1CVssWriter@@UEAA@XZ",
        ptr: crate::Ptr(cvss_writer_dtor as *const ()),
    },
    crate::Export {
        name: "?Initialize@CVssWriter@@QEAAJU_GUID@@PEBGW4VSS_USAGE_TYPE@@W4VSS_SOURCE_TYPE@@W4_VSS_APPLICATION_LEVEL@@KW4VSS_ALTERNATE_WRITER_STATE@@_N1@Z",
        ptr: crate::Ptr(cvss_writer_initialize as *const ()),
    },
    crate::Export {
        name: "?Subscribe@CVssWriter@@QEAAJK@Z",
        ptr: crate::Ptr(cvss_writer_subscribe as *const ()),
    },
    crate::Export {
        name: "?Unsubscribe@CVssWriter@@QEAAJXZ",
        ptr: crate::Ptr(cvss_writer_unsubscribe as *const ()),
    },
    crate::Export {
        name: "?CreateVssBackupComponents@@YAJPEAPEAVIVssBackupComponents@@@Z",
        ptr: crate::Ptr(CreateVssBackupComponentsInternal as *const ()),
    },
    crate::Export {
        name: "?CreateVssExamineWriterMetadata@@YAJPEAGPEAPEAVIVssExamineWriterMetadata@@@Z",
        ptr: crate::Ptr(CreateVssExamineWriterMetadataInternal as *const ()),
    },
    crate::Export {
        name: "?AreComponentsSelected@CVssWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?GetBackupType@CVssWriter@@IEBA?AW4_VSS_BACKUP_TYPE@@XZ",
        ptr: crate::Ptr(cvss_writer_get_backup_type as *const ()),
    },
    crate::Export {
        name: "?GetContext@CVssWriter@@IEBAJXZ",
        ptr: crate::Ptr(cvss_writer_get_context as *const ()),
    },
    crate::Export {
        name: "?GetCurrentLevel@CVssWriter@@IEBA?AW4_VSS_APPLICATION_LEVEL@@XZ",
        ptr: crate::Ptr(cvss_writer_get_current_level as *const ()),
    },
    crate::Export {
        name: "?GetCurrentSnapshotSetId@CVssWriter@@IEBA?AU_GUID@@XZ",
        ptr: crate::Ptr(cvss_writer_get_snapshot_set_id as *const ()),
    },
    crate::Export {
        name: "?GetCurrentVolumeCount@CVssWriter@@IEBAIXZ",
        ptr: crate::Ptr(cvss_writer_get_volume_count as *const ()),
    },
    crate::Export {
        name: "?GetCurrentVolumeArray@CVssWriter@@IEBAPEAPEBGXZ",
        ptr: crate::Ptr(cvss_writer_get_volume_array as *const ()),
    },
    crate::Export {
        name: "?GetRestoreType@CVssWriter@@IEBA?AW4_VSS_RESTORE_TYPE@@XZ",
        ptr: crate::Ptr(cvss_writer_get_restore_type as *const ()),
    },
    crate::Export {
        name: "?GetSnapshotDeviceName@CVssWriter@@IEBAJPEBGPEAPEBG@Z",
        ptr: crate::Ptr(cvss_writer_get_snapshot_device_name as *const ()),
    },
    crate::Export {
        name: "?InstallAlternateWriter@CVssWriter@@QEAAJU_GUID@@0@Z",
        ptr: crate::Ptr(cvss_writer_not_impl as *const ()),
    },
    crate::Export {
        name: "?IsBootableSystemStateBackedUp@CVssWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?IsPartialFileSupportEnabled@CVssWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?IsPathAffected@CVssWriter@@IEBA_NPEBG@Z",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?SetWriterFailure@CVssWriter@@IEAAJJ@Z",
        ptr: crate::Ptr(cvss_writer_set_failure as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// ---------------------------------------------------------------------------
// CVssWriter state tracking
// ---------------------------------------------------------------------------

#[derive(Default)]
struct WriterState {
    writer_id: Guid,
    name: String,
    usage_type: u32,
    source_type: u32,
    app_level: u32,
    subscribed: bool,
    last_failure: HRESULT,
}

fn writer_states() -> &'static Mutex<HashMap<usize, WriterState>> {
    static S: OnceLock<Mutex<HashMap<usize, WriterState>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "win64" fn cvss_writer_ctor(writer: *mut c_void) -> *mut c_void {
    if !writer.is_null() {
        std::ptr::write_unaligned(writer as *mut *mut c_void, std::ptr::null_mut());
        writer_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(writer as usize, WriterState::default());
    }
    writer
}

unsafe extern "win64" fn cvss_writer_dtor(writer: *mut c_void) {
    if !writer.is_null() {
        writer_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(writer as usize));
    }
}

unsafe extern "win64" fn cvss_writer_initialize(
    writer: *mut c_void,
    id: *const Guid,
    name: LPCWSTR,
    usage_type: u32,
    source_type: u32,
    app_level: u32,
    _timeout_ms: u32,
    _alt_writer_state: u32,
    _throttle: u8,
    _instance_name: LPCWSTR,
) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let gid = read_guid(id).unwrap_or(Guid::ZERO);
    let wname = read_wide_z_opt(name, 1024).unwrap_or_default();
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    let st = map.entry(writer as usize).or_default();
    st.writer_id = gid;
    st.name = wname;
    st.usage_type = usage_type;
    st.source_type = source_type;
    st.app_level = app_level;
    S_OK
}

unsafe extern "win64" fn cvss_writer_subscribe(writer: *mut c_void, _flags: u32) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(writer as usize).or_default().subscribed = true;
    S_OK
}

unsafe extern "win64" fn cvss_writer_unsubscribe(writer: *mut c_void) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = map.get_mut(&(writer as usize)) {
        st.subscribed = false;
    }
    S_OK
}

unsafe extern "win64" fn cvss_writer_return_false(_writer: *mut c_void) -> u8 {
    0
}

unsafe extern "win64" fn cvss_writer_get_backup_type(_writer: *mut c_void) -> u32 {
    0 // VSS_BT_UNDEFINED
}

unsafe extern "win64" fn cvss_writer_get_context(_writer: *mut c_void) -> i32 {
    0 // VSS_CTX_BACKUP
}

unsafe extern "win64" fn cvss_writer_get_current_level(writer: *mut c_void) -> u32 {
    writer_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(writer as usize))
        .map_or(2, |s| s.app_level)
}

/// Hidden sret return on Win64: `GUID` (16 bytes) passed via `rdx` and returned in `rax`.
unsafe extern "win64" fn cvss_writer_get_snapshot_set_id(
    _writer: *mut c_void,
    sret: *mut Guid,
) -> *mut Guid {
    if !sret.is_null() {
        write_guid(sret, Guid::ZERO);
    }
    sret
}

unsafe extern "win64" fn cvss_writer_get_volume_count(_writer: *mut c_void) -> u32 {
    0
}

unsafe extern "win64" fn cvss_writer_get_volume_array(_writer: *mut c_void) -> *const LPCWSTR {
    std::ptr::null()
}

unsafe extern "win64" fn cvss_writer_get_restore_type(_writer: *mut c_void) -> u32 {
    0 // VSS_RTYPE_UNDEFINED
}

unsafe extern "win64" fn cvss_writer_get_snapshot_device_name(
    _writer: *mut c_void,
    _orig_volume: LPCWSTR,
    out_device: *mut LPCWSTR,
) -> HRESULT {
    if !out_device.is_null() {
        std::ptr::write_unaligned(out_device, std::ptr::null());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn cvss_writer_set_failure(writer: *mut c_void, hr: HRESULT) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    writer_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(writer as usize)
        .or_default()
        .last_failure = hr;
    S_OK
}

unsafe extern "win64" fn cvss_writer_not_impl(_writer: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Exported C / Internal VSS APIs
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VSS_SNAPSHOT_PROP {
    pub m_SnapshotId: Guid,
    pub m_SnapshotSetId: Guid,
    pub m_lSnapshotsCount: i32,
    pub _pad0: u32,
    pub m_pwszSnapshotDeviceObject: LPWSTR,
    pub m_pwszOriginalVolumeName: LPWSTR,
    pub m_pwszOriginatingMachine: LPWSTR,
    pub m_pwszServiceMachine: LPWSTR,
    pub m_pwszExposedName: LPWSTR,
    pub m_pwszExposedPath: LPWSTR,
    pub m_ProviderId: Guid,
    pub m_lSnapshotAttributes: i32,
    pub _pad1: u32,
    pub m_tsCreationTimestamp: i64,
    pub m_eStatus: i32,
    pub _pad2: u32,
}

pub unsafe extern "win64" fn CreateVssBackupComponentsInternal(
    backup: *mut *mut c_void,
) -> HRESULT {
    write_null_out(backup);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateVssExamineWriterMetadataInternal(
    _xml: LPCWSTR,
    metadata: *mut *mut c_void,
) -> HRESULT {
    write_null_out(metadata);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateVssExpressWriterInternal(
    writer: *mut *mut c_void,
) -> HRESULT {
    write_null_out(writer);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateWriter(writer: *mut *mut c_void) -> HRESULT {
    write_null_out(writer);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateWriterEx(writer: *mut *mut c_void) -> HRESULT {
    write_null_out(writer);
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetProviderMgmtInterface(
    _provider_id: *const Guid,
    _iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetProviderMgmtInterfaceInternal(
    provider_id: *const Guid,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    GetProviderMgmtInterface(provider_id, iid, out)
}

pub unsafe extern "win64" fn IsVolumeSnapshotted(
    volume_name: LPWSTR,
    snapshots_present: *mut BOOL,
    snapshot_capability: *mut i32,
) -> HRESULT {
    if volume_name.is_null() || snapshots_present.is_null() || snapshot_capability.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(snapshots_present, FALSE);
    std::ptr::write_unaligned(snapshot_capability, 0);
    S_OK
}

pub unsafe extern "win64" fn IsVolumeSnapshottedInternal(
    volume_name: LPWSTR,
    snapshots_present: *mut BOOL,
    snapshot_capability: *mut i32,
) -> HRESULT {
    IsVolumeSnapshotted(volume_name, snapshots_present, snapshot_capability)
}

pub unsafe extern "win64" fn ShouldBlockRevert(
    volume_name: LPCWSTR,
    block: *mut u8,
) -> HRESULT {
    if volume_name.is_null() || block.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(block, 0);
    S_OK
}

pub unsafe extern "win64" fn ShouldBlockRevertInternal(
    volume_name: LPCWSTR,
    block: *mut u8,
) -> HRESULT {
    ShouldBlockRevert(volume_name, block)
}

pub unsafe extern "win64" fn VssFreeSnapshotProperties(prop: *mut VSS_SNAPSHOT_PROP) {
    if prop.is_null() {
        return;
    }
    let cur = std::ptr::read_unaligned(prop);
    for p in [
        cur.m_pwszSnapshotDeviceObject,
        cur.m_pwszOriginalVolumeName,
        cur.m_pwszOriginatingMachine,
        cur.m_pwszServiceMachine,
        cur.m_pwszExposedName,
        cur.m_pwszExposedPath,
    ] {
        if !p.is_null() {
            CoTaskMemFree(p as *mut c_void);
        }
    }
    std::ptr::write_bytes(prop as *mut u8, 0, std::mem::size_of::<VSS_SNAPSHOT_PROP>());
}

pub unsafe extern "win64" fn VssFreeSnapshotPropertiesInternal(prop: *mut VSS_SNAPSHOT_PROP) {
    VssFreeSnapshotProperties(prop);
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use crate::strings::to_wide_z;

    #[test]
    fn cvss_writer_lifecycle_and_volume_queries() {
        unsafe {
            let mut raw_writer = [0usize; 4];
            let wptr = raw_writer.as_mut_ptr() as *mut c_void;
            assert_eq!(cvss_writer_ctor(wptr), wptr);

            let wid = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let wname = to_wide_z("TestWriter");
            assert_eq!(
                cvss_writer_initialize(wptr, &wid, wname.as_ptr(), 1, 2, 3, 60_000, 0, 0, std::ptr::null()),
                S_OK
            );
            assert_eq!(cvss_writer_get_current_level(wptr), 3);
            assert_eq!(cvss_writer_subscribe(wptr, 1), S_OK);
            assert_eq!(cvss_writer_set_failure(wptr, E_FAIL), S_OK);
            assert_eq!(cvss_writer_unsubscribe(wptr), S_OK);

            let mut sret = guid("ffffffff-ffff-ffff-ffff-ffffffffffff");
            assert_eq!(cvss_writer_get_snapshot_set_id(wptr, &mut sret), &mut sret as *mut Guid);
            assert_eq!(sret, Guid::ZERO);
            cvss_writer_dtor(wptr);

            // Volume queries
            let vol = to_wide_z("C:\\");
            let mut present = TRUE;
            let mut cap = 99;
            assert_eq!(
                IsVolumeSnapshotted(vol.as_ptr() as *mut u16, &mut present, &mut cap),
                S_OK
            );
            assert_eq!(present, FALSE);
            assert_eq!(cap, 0);

            let mut block = 1u8;
            assert_eq!(ShouldBlockRevert(vol.as_ptr(), &mut block), S_OK);
            assert_eq!(block, 0);

            // CreateVssBackupComponentsInternal returns honest E_NOTIMPL and nulls out-ptr.
            let mut bc = 0x1234usize as *mut c_void;
            assert_eq!(CreateVssBackupComponentsInternal(&mut bc), E_NOTIMPL);
            assert!(bc.is_null());
        }
    }
}
