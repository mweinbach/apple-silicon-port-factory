// Ported from Wine 11.23 dlls/vssapi/ (LGPL-2.1-or-later)
//! `vssapi.dll`: Volume Shadow Copy Service (VSS) C and C++ (`CVssWriter`) APIs.
//!
//! Exports both standard C entry points (`CreateVssBackupComponentsInternal`,
//! `IsVolumeSnapshotted`, `ShouldBlockRevert`, `VssFreeSnapshotProperties`, etc.) and Win64
//! MSVC-mangled `CVssWriter` / `CreateVssBackupComponents` symbols via `EXTRA_EXPORTS`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{write_guid, write_null_out, Guid};
use crate::kernel32::guest::{self, OutputBatch, RecordInput};
use crate::misc::combase::interface::InputWatch;
use crate::misc::ole32::CoTaskMemFree;
use crate::kernel32::memory::inaccessible;
use crate::types::*;

mod jet642;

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
        ptr: crate::Ptr(cvss_writer_path_affected as *const ()),
    },
    crate::Export {
        name: "?SetWriterFailure@CVssWriter@@IEAAJJ@Z",
        ptr: crate::Ptr(cvss_writer_set_failure as *const ()),
    },
    crate::Export {
        name: "??0CVssJetWriter@@QEAA@XZ",
        ptr: crate::Ptr(jet_ctor as *const ()),
    },
    crate::Export {
        name: "??1CVssJetWriter@@UEAA@XZ",
        ptr: crate::Ptr(cvss_writer_dtor as *const ()),
    },
    crate::Export {
        name: "?AreComponentsSelected@CVssJetWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?GetBackupType@CVssJetWriter@@IEBA?AW4_VSS_BACKUP_TYPE@@XZ",
        ptr: crate::Ptr(cvss_writer_get_backup_type as *const ()),
    },
    crate::Export {
        name: "?GetContext@CVssJetWriter@@IEBAJXZ",
        ptr: crate::Ptr(cvss_writer_get_context as *const ()),
    },
    crate::Export {
        name: "?GetCurrentLevel@CVssJetWriter@@IEBA?AW4_VSS_APPLICATION_LEVEL@@XZ",
        ptr: crate::Ptr(cvss_writer_get_current_level as *const ()),
    },
    crate::Export {
        name: "?GetCurrentSnapshotSetId@CVssJetWriter@@IEBA?AU_GUID@@XZ",
        ptr: crate::Ptr(cvss_writer_get_snapshot_set_id as *const ()),
    },
    crate::Export {
        name: "?GetCurrentVolumeArray@CVssJetWriter@@IEBAPEAPEBGXZ",
        ptr: crate::Ptr(cvss_writer_get_volume_array as *const ()),
    },
    crate::Export {
        name: "?GetCurrentVolumeCount@CVssJetWriter@@IEBAIXZ",
        ptr: crate::Ptr(cvss_writer_get_volume_count as *const ()),
    },
    crate::Export {
        name: "?GetRestoreType@CVssJetWriter@@IEBA?AW4_VSS_RESTORE_TYPE@@XZ",
        ptr: crate::Ptr(cvss_writer_get_restore_type as *const ()),
    },
    crate::Export {
        name: "?GetSnapshotDeviceName@CVssJetWriter@@IEBAJPEBGPEAPEBG@Z",
        ptr: crate::Ptr(cvss_writer_get_snapshot_device_name as *const ()),
    },
    crate::Export {
        name: "?Initialize@CVssJetWriter@@QEAAJU_GUID@@PEBG_N211K@Z",
        ptr: crate::Ptr(jet_initialize as *const ()),
    },
    crate::Export {
        name: "?IsBootableSystemStateBackedUp@CVssJetWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?IsPartialFileSupportEnabled@CVssJetWriter@@IEBA_NXZ",
        ptr: crate::Ptr(cvss_writer_return_false as *const ()),
    },
    crate::Export {
        name: "?IsPathAffected@CVssJetWriter@@IEBA_NPEBG@Z",
        ptr: crate::Ptr(cvss_writer_path_affected as *const ()),
    },
    crate::Export {
        name: "?OnAbortBegin@CVssJetWriter@@UEAAXXZ",
        ptr: crate::Ptr(jet642::OnAbortBegin as *const ()),
    },
    crate::Export {
        name: "?OnAbortEnd@CVssJetWriter@@UEAAXXZ",
        ptr: crate::Ptr(jet642::OnAbortEnd as *const ()),
    },
    crate::Export {
        name: "?OnBackupCompleteBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(jet642::OnBackupCompleteBegin as *const ()),
    },
    crate::Export {
        name: "?OnBackupCompleteEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        ptr: crate::Ptr(jet642::OnBackupCompleteEnd as *const ()),
    },
    crate::Export {
        name: "?OnFreezeBegin@CVssJetWriter@@UEAA_NXZ",
        ptr: crate::Ptr(jet642::OnFreezeBegin as *const ()),
    },
    crate::Export {
        name: "?OnFreezeEnd@CVssJetWriter@@UEAA_N_N@Z",
        ptr: crate::Ptr(jet642::OnFreezeEnd as *const ()),
    },
    crate::Export {
        name: "?OnIdentify@CVssJetWriter@@UEAA_NPEAVIVssCreateWriterMetadata@@@Z",
        ptr: crate::Ptr(jet642::OnIdentify as *const ()),
    },
    crate::Export {
        name: "?OnPostRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(jet642::OnPostRestoreBegin as *const ()),
    },
    crate::Export {
        name: "?OnPostRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        ptr: crate::Ptr(jet642::OnPostRestoreEnd as *const ()),
    },
    crate::Export {
        name: "?OnPostSnapshot@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(jet642::OnPostSnapshot as *const ()),
    },
    crate::Export {
        name: "?OnPreRestoreBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(jet642::OnPreRestoreBegin as *const ()),
    },
    crate::Export {
        name: "?OnPreRestoreEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        ptr: crate::Ptr(jet642::OnPreRestoreEnd as *const ()),
    },
    crate::Export {
        name: "?OnPrepareBackupBegin@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(jet642::OnPrepareBackupBegin as *const ()),
    },
    crate::Export {
        name: "?OnPrepareBackupEnd@CVssJetWriter@@UEAA_NPEAVIVssWriterComponents@@_N@Z",
        ptr: crate::Ptr(jet642::OnPrepareBackupEnd as *const ()),
    },
    crate::Export {
        name: "?OnPrepareSnapshotBegin@CVssJetWriter@@UEAA_NXZ",
        ptr: crate::Ptr(jet642::OnPrepareSnapshotBegin as *const ()),
    },
    crate::Export {
        name: "?OnPrepareSnapshotEnd@CVssJetWriter@@UEAA_N_N@Z",
        ptr: crate::Ptr(jet642::OnPrepareSnapshotEnd as *const ()),
    },
    crate::Export {
        name: "?OnThawBegin@CVssJetWriter@@UEAA_NXZ",
        ptr: crate::Ptr(jet642::OnThawBegin as *const ()),
    },
    crate::Export {
        name: "?OnThawEnd@CVssJetWriter@@UEAA_N_N@Z",
        ptr: crate::Ptr(jet642::OnThawEnd as *const ()),
    },
    crate::Export {
        name: "?OnBackOffIOOnVolume@CVssWriter@@UEAA_NPEAGU_GUID@@1@Z",
        ptr: crate::Ptr(default_volume as *const ()),
    },
    crate::Export {
        name: "?OnBackupComplete@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnBackupShutdown@CVssWriter@@UEAA_NU_GUID@@@Z",
        ptr: crate::Ptr(default_backup_shutdown as *const ()),
    },
    crate::Export {
        name: "?OnContinueIOOnVolume@CVssWriter@@UEAA_NPEAGU_GUID@@1@Z",
        ptr: crate::Ptr(default_volume as *const ()),
    },
    crate::Export {
        name: "?OnIdentify@CVssWriter@@UEAA_NPEAVIVssCreateWriterMetadata@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnPostRestore@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnPostSnapshot@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnPreRestore@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnPrepareBackup@CVssWriter@@UEAA_NPEAVIVssWriterComponents@@@Z",
        ptr: crate::Ptr(default_component as *const ()),
    },
    crate::Export {
        name: "?OnVSSApplicationStartup@CVssWriter@@UEAA_NXZ",
        ptr: crate::Ptr(default_notification as *const ()),
    },
    crate::Export {
        name: "?OnVSSShutdown@CVssWriter@@UEAA_NXZ",
        ptr: crate::Ptr(default_notification as *const ()),
    },
    crate::Export {
        name: "?SetWriterFailure@CVssJetWriter@@IEAAJJ@Z",
        ptr: crate::Ptr(cvss_writer_set_failure as *const ()),
    },
    crate::Export {
        name: "?Uninitialize@CVssJetWriter@@QEAAXXZ",
        ptr: crate::Ptr(jet_uninitialize as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// ---------------------------------------------------------------------------
// CVssWriter state tracking
// ---------------------------------------------------------------------------

struct WriterState {
    owner: Arc<InputWatch>,
    tracing: Option<Arc<jet642::Provider>>,
    jet: bool,
    writer_id: Guid,
    name: String,
    usage_type: u32,
    source_type: u32,
    app_level: u32,
    subscribed: bool,
    last_failure: HRESULT,
}

impl WriterState {
    fn initialized(&self) -> bool {
        self.tracing.is_some() && self.owner.live()
    }
}

fn writer_states() -> &'static Mutex<HashMap<usize, WriterState>> {
    static S: OnceLock<Mutex<HashMap<usize, WriterState>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "win64" fn cvss_writer_ctor(writer: *mut c_void) -> *mut c_void {
    construct(writer, false)
}

// Wine 12.0-rc2 dlls/vssapi/main.c and include/vss.idl, copyright
// 2014 Hans Leidekker for CodeWeavers, LGPL-2.1-or-later. Only the
// leading vptr is public to this shim. Keep state outside guest storage.
unsafe fn construct(writer: LPVOID, jet: bool) -> LPVOID {
    let Some(slot) = OutputBatch::capture([(writer as usize, 8)]) else {
        return std::ptr::null_mut();
    };
    let Ok(owner) = InputWatch::capture(writer as usize, 8) else {
        return std::ptr::null_mut();
    };
    let mut map = live_writers();
    if (map.len() >= 256 && !map.contains_key(&(writer as usize))) || !slot.publish([&[0; 8]]) {
        return std::ptr::null_mut();
    }
    let old = map.insert(writer as usize, WriterState {
        owner: Arc::new(owner), tracing: None, jet, writer_id: Guid::ZERO,
        name: String::new(), usage_type: 0, source_type: 0, app_level: 0,
        subscribed: false, last_failure: S_OK,
    });
    drop(map);
    drop(old);
    writer
}

// Retire ETW registrations outside the writer table, including when the
// guest skipped destruction.
fn live_writers() -> std::sync::MutexGuard<'static, HashMap<usize, WriterState>> {
    loop {
        let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
        let retired: Vec<_> = map.extract_if(|_, state| !state.owner.live()).collect();
        if retired.is_empty() {
            return map;
        }
        drop(map);
        drop(retired);
    }
}

unsafe extern "win64" fn cvss_writer_dtor(writer: *mut c_void) {
    if !writer.is_null() {
        let _removed = writer_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(writer as usize));
    }
}

unsafe fn writer_identity(id: *const Guid, name: LPCWSTR) -> Option<(Guid, String)> {
    let id = Guid::from_bytes(guest::read(id.cast()).ok()?);
    let bytes = RecordInput::wide_bytes(name, 1024).ok()?;
    if bytes.is_empty() || id == Guid::ZERO {
        return None;
    }
    let units: Vec<_> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    Some((id, String::from_utf16_lossy(&units)))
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
    let Some((gid, wname)) = writer_identity(id, name) else {
        return E_INVALIDARG;
    };
    let owner = {
        let map = live_writers();
        let Some(st) = map.get(&(writer as usize)).filter(|s| !s.jet && !s.initialized()) else {
            return E_FAIL;
        };
        st.owner.clone()
    };
    let tracing = jet642::Provider::acquire();
    let mut map = live_writers();
    let Some(st) = map.get_mut(&(writer as usize)) else {
        return E_FAIL;
    };
    if !Arc::ptr_eq(&owner, &st.owner) || st.initialized() {
        return E_FAIL;
    }
    st.tracing = Some(tracing);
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
    let Some(st) = map.get_mut(&(writer as usize)).filter(|st| st.initialized()) else {
        return E_FAIL;
    };
    st.subscribed = true;
    S_OK
}

unsafe extern "win64" fn cvss_writer_unsubscribe(writer: *mut c_void) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = map.get_mut(&(writer as usize)).filter(|st| st.initialized()) else {
        return E_FAIL;
    };
    st.subscribed = false;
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
        .filter(|s| s.initialized())
        .map_or(u32::MAX, |s| s.app_level) // VSS_APP_AUTO until initialized
}

/// Hidden sret return on Win64: `GUID` (16 bytes) passed via `rdx` and returned in `rax`.
unsafe extern "win64" fn cvss_writer_get_snapshot_set_id(
    _writer: *mut c_void,
    sret: *mut Guid,
) -> *mut Guid {
    if sret.is_null() || inaccessible(sret as usize, 16, true).is_some() {
        return std::ptr::null_mut();
    }
    write_guid(sret, Guid::ZERO);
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
    writer: *mut c_void,
    _orig_volume: LPCWSTR,
    out_device: *mut LPCWSTR,
) -> HRESULT {
    if !writer_states().lock().unwrap_or_else(|e| e.into_inner())
        .get(&(writer as usize)).is_some_and(|st| st.initialized())
    {
        return E_FAIL;
    }
    if out_device.is_null() || inaccessible(out_device as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    out_device.write_unaligned(std::ptr::null());
    E_NOTIMPL
}

unsafe extern "win64" fn cvss_writer_set_failure(writer: *mut c_void, hr: HRESULT) -> HRESULT {
    if writer.is_null() {
        return E_INVALIDARG;
    }
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = map.get_mut(&(writer as usize)).filter(|st| st.initialized()) else {
        return E_FAIL;
    };
    state.last_failure = hr;
    S_OK
}

unsafe extern "win64" fn cvss_writer_not_impl(
    _writer: *mut c_void, _writer_id: *const Guid, _class_id: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn cvss_writer_path_affected(_writer: LPVOID, _path: LPCWSTR) -> u8 {
    // No volume is currently selected by a live snapshot operation.
    0
}

// WinSDK vswriter.h, CVssWriter's optional notification implementations
// (OnIdentify through OnVSSApplicationStartup) deliberately return true and
// do not dereference the event arguments. Keep the bool and GUID call ABI.
// This does not acknowledge creation of any snapshot. The four mandatory
// PrepareSnapshot/Freeze/Thaw/Abort virtuals have no such base implementation.
unsafe extern "win64" fn default_notification(writer: LPVOID) -> u8 {
    u8::from(!writer.is_null() && inaccessible(writer as usize, 8, false).is_none())
}

unsafe extern "win64" fn default_component(writer: LPVOID, _components: LPVOID) -> u8 {
    default_notification(writer)
}

unsafe extern "win64" fn default_backup_shutdown(writer: LPVOID, _set: *const Guid) -> u8 {
    default_notification(writer)
}

unsafe extern "win64" fn default_volume(
    writer: LPVOID, _name: LPWSTR, _snapshot: *const Guid, _provider: *const Guid,
) -> u8 {
    default_notification(writer)
}

unsafe extern "win64" fn jet_ctor(writer: LPVOID) -> LPVOID {
    construct(writer, true)
}

unsafe extern "win64" fn jet_uninitialize(writer: LPVOID) {
    let mut map = writer_states().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state) = map.get_mut(&(writer as usize)).filter(|state| state.jet) {
        state.tracing = None;
        state.subscribed = false;
        state.last_failure = S_OK;
    }
}

unsafe extern "win64" fn jet_initialize(
    writer: LPVOID, id: *const Guid, name: LPCWSTR, _option_a: u8, _option_b: u8,
    _first: LPCWSTR, _second: LPCWSTR, _timeout: u32,
) -> HRESULT {
    if writer.is_null() || writer_identity(id, name).is_none() {
        return E_INVALIDARG;
    }
    if !writer_states().lock().unwrap_or_else(|e| e.into_inner())
        .get(&(writer as usize)).is_some_and(|state| state.jet && state.owner.live())
    {
        return E_FAIL;
    }
    // No ESE backup engine is registered in this process. The writer
    // remains detached and all protected queries reflect that state.
    log::warn!("vssapi!CVssJetWriter::Initialize requires an ESE backup engine");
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
    fn sdk_default_notifications_keep_arguments_untouched_and_do_not_start_a_snapshot() {
        use std::ptr::{null, null_mut};
        unsafe {
            let mut bytes = [0x55u8; 18];
            let writer = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(cvss_writer_ctor(writer), writer);
            assert_eq!(cvss_writer_get_current_level(writer), u32::MAX);
            assert_eq!(cvss_writer_subscribe(writer, 1), E_FAIL);
            assert_eq!(cvss_writer_unsubscribe(writer), E_FAIL);
            let unchanged = bytes;
            let id = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let mut name = to_wide_z("D:\\");
            assert_eq!(default_notification(writer), 1);
            assert_eq!(default_component(writer, null_mut()), 1);
            assert_eq!(default_backup_shutdown(writer, &id), 1);
            assert_eq!(default_volume(writer, name.as_mut_ptr(), &id, &id), 1);
            assert_eq!(default_notification(null_mut()), 0);
            assert_eq!(cvss_writer_get_volume_count(writer), 0);
            assert_eq!(cvss_writer_get_snapshot_device_name(writer, null(), null_mut()), E_FAIL);
            assert_eq!(bytes, unchanged);
            assert_eq!(name, to_wide_z("D:\\"));
            cvss_writer_dtor(writer);
        }
    }

    #[test]
    fn jet_completion_preserves_the_result_byte_without_accessing_objects() {
        use std::ptr::null_mut;
        unsafe {
            let mut bytes = [0x55u8; 24];
            let writer = bytes.as_mut_ptr().add(1).cast();
            for result in [0, 1, 0x81] {
                for end in [jet642::OnFreezeEnd, jet642::OnThawEnd, jet642::OnPrepareSnapshotEnd] {
                    assert_eq!(end(writer, result), result);
                }
                assert_eq!(jet642::OnPrepareBackupEnd(writer, null_mut(), result), result);
                assert_eq!(jet642::OnPrepareBackupEnd(null_mut(), writer, result), result);
            }
            assert_eq!(bytes, [0x55; 24]);
        }
    }

    #[test]
    fn detached_jet_writer_has_no_snapshot_and_never_registers_an_ese_backend() {
        use std::ptr::{null, null_mut};
        unsafe {
            let mut bytes = [0xa5u8; 18];
            let writer = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(jet_ctor(writer), writer);
            assert_eq!(bytes[0], 0xa5);
            assert_eq!(&bytes[1..9], &[0;8]);
            assert_eq!(&bytes[9..], &[0xa5;9]);
            let id = guid("11223344-5566-7788-99aa-bbccddeeff00");
            let name = to_wide_z("LocalJet");
            let init = |id| jet_initialize(writer, id, name.as_ptr(), 0, 0, null(), null(), 0);
            assert_eq!(init(null()), E_INVALIDARG);
            assert_eq!(init(&id), E_NOTIMPL);
            assert_eq!(cvss_writer_set_failure(writer, E_FAIL), E_FAIL);
            assert_eq!(cvss_writer_get_current_level(writer), u32::MAX);
            assert_eq!(cvss_writer_get_backup_type(writer), 0);
            assert_eq!(cvss_writer_get_volume_count(writer), 0);
            assert!(cvss_writer_get_volume_array(writer).is_null());
            assert_eq!(cvss_writer_path_affected(writer, name.as_ptr()), 0);
            let mut dest = [0x88u8; 18];
            let out = dest.as_mut_ptr().add(1).cast();
            assert_eq!(cvss_writer_get_snapshot_set_id(writer, out), out);
            assert_eq!(dest[0], 0x88);
            assert_eq!(&dest[1..17], &[0;16]);
            assert_eq!(dest[17], 0x88);
            assert!(cvss_writer_get_snapshot_set_id(writer, null_mut()).is_null());
            jet_uninitialize(writer);
            cvss_writer_dtor(writer);
            assert_eq!(init(&id), E_FAIL);
            assert!(!writer_states().lock().unwrap().contains_key(&(writer as usize)));
        }
    }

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
