// Ported from Wine 11.23 dlls/twaindsm/ & dlls/twain_32/ (LGPL-2.1-or-later)
//! `twaindsm.dll` (and `twain_32.dll` alias): TWAIN 1.x/2.x Data Source Manager
//! implementing `DSM_Entry` (`DG_CONTROL` / `DAT_PARENT`, `DAT_IDENTITY`,
//! `DAT_STATUS`, `DAT_ENTRYPOINT`, `DAT_EVENT`, `DAT_USERINTERFACE`,
//! `DAT_CALLBACK`/`DAT_CALLBACK2`, `DAT_NULL`) and `.ds` source routing.

#![allow(non_camel_case_types, non_snake_case)]

use crate::kernel32::memory::{GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock};
use crate::kernel32::module::{FreeLibrary, GetProcAddress, LoadLibraryW};
use crate::kernel32::sysinfo::GetWindowsDirectoryW;
use crate::path as vfs;
use crate::types::{DWORD, HMODULE, HWND, LPVOID};
use crate::user32::{message, misc as user_misc, LPARAM, MSG, WPARAM};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "DSM_Entry")];

// Protocol version (<twain.h>)
pub const TWON_PROTOCOLMAJOR: u16 = 1;
pub const TWON_PROTOCOLMINOR: u16 = 8;

// Data Groups
pub const DG_CONTROL: u32 = 0x0001;
pub const DG_IMAGE: u32 = 0x0002;
pub const DG_AUDIO: u32 = 0x0004;

// TWAIN 2.x flags
pub const DF_DSM2: u32 = 0x1000_0000;
pub const DF_APP2: u32 = 0x2000_0000;
pub const DF_DS2: u32 = 0x4000_0000;

// Data Argument Types (DG_CONTROL)
pub const DAT_NULL: u16 = 0x0000;
pub const DAT_CAPABILITY: u16 = 0x0001;
pub const DAT_EVENT: u16 = 0x0002;
pub const DAT_IDENTITY: u16 = 0x0003;
pub const DAT_PARENT: u16 = 0x0004;
pub const DAT_PENDINGXFERS: u16 = 0x0005;
pub const DAT_SETUPMEMXFER: u16 = 0x0006;
pub const DAT_SETUPFILEXFER: u16 = 0x0007;
pub const DAT_STATUS: u16 = 0x0008;
pub const DAT_USERINTERFACE: u16 = 0x0009;
pub const DAT_XFERGROUP: u16 = 0x000A;
pub const DAT_CALLBACK: u16 = 0x0010;
pub const DAT_CALLBACK2: u16 = 0x0012;
pub const DAT_ENTRYPOINT: u16 = 0x0403;

// Messages
pub const MSG_NULL: u16 = 0x0000;
pub const MSG_GET: u16 = 0x0001;
pub const MSG_GETCURRENT: u16 = 0x0002;
pub const MSG_GETDEFAULT: u16 = 0x0003;
pub const MSG_GETFIRST: u16 = 0x0004;
pub const MSG_GETNEXT: u16 = 0x0005;
pub const MSG_SET: u16 = 0x0006;
pub const MSG_RESET: u16 = 0x0007;
pub const MSG_QUERYSUPPORT: u16 = 0x0008;
pub const MSG_XFERREADY: u16 = 0x0101;
pub const MSG_CLOSEDSREQ: u16 = 0x0102;
pub const MSG_CLOSEDSOK: u16 = 0x0103;
pub const MSG_DEVICEEVENT: u16 = 0x0104;
pub const MSG_OPENDSM: u16 = 0x0301;
pub const MSG_CLOSEDSM: u16 = 0x0302;
pub const MSG_OPENDS: u16 = 0x0401;
pub const MSG_CLOSEDS: u16 = 0x0402;
pub const MSG_USERSELECT: u16 = 0x0403;
pub const MSG_DISABLEDS: u16 = 0x0501;
pub const MSG_ENABLEDS: u16 = 0x0502;
pub const MSG_ENABLEDSUIONLY: u16 = 0x0503;
pub const MSG_PROCESSEVENT: u16 = 0x0601;
pub const MSG_ENDXFER: u16 = 0x0701;
pub const MSG_REGISTER_CALLBACK: u16 = 0x0902;

// Return Codes
pub const TWRC_SUCCESS: u16 = 0;
pub const TWRC_FAILURE: u16 = 1;
pub const TWRC_CHECKSTATUS: u16 = 2;
pub const TWRC_CANCEL: u16 = 3;
pub const TWRC_DSEVENT: u16 = 4;
pub const TWRC_NOTDSEVENT: u16 = 5;
pub const TWRC_XFERDONE: u16 = 6;
pub const TWRC_ENDOFLIST: u16 = 7;

// Condition Codes
pub const TWCC_SUCCESS: u16 = 0;
pub const TWCC_BUMMER: u16 = 1;
pub const TWCC_LOWMEMORY: u16 = 2;
pub const TWCC_NODS: u16 = 3;
pub const TWCC_MAXCONNECTIONS: u16 = 4;
pub const TWCC_OPERATIONERROR: u16 = 5;
pub const TWCC_BADCAP: u16 = 6;
pub const TWCC_BADPROTOCOL: u16 = 9;
pub const TWCC_BADVALUE: u16 = 10;
pub const TWCC_SEQERROR: u16 = 11;
pub const TWCC_BADDEST: u16 = 12;

const GMEM_MOVEABLE: u32 = 0x0002;
const PM_NOREMOVE: u32 = 0x0000;

/// TWAIN structures are 2-byte packed (`#pragma pack(push, 2)` in `<twain.h>`).
#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_VERSION {
    pub MajorNum: u16,
    pub MinorNum: u16,
    pub Language: u16,
    pub Country: u16,
    pub Info: [u8; 34],
}
const _: () = assert!(std::mem::size_of::<TW_VERSION>() == 42);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_IDENTITY {
    pub Id: u32,
    pub Version: TW_VERSION,
    pub ProtocolMajor: u16,
    pub ProtocolMinor: u16,
    pub SupportedGroups: u32,
    pub Manufacturer: [u8; 34],
    pub ProductFamily: [u8; 34],
    pub ProductName: [u8; 34],
}
const _: () = assert!(std::mem::size_of::<TW_IDENTITY>() == 156);

#[repr(C, packed(2))]
#[derive(Clone, Copy, Default)]
pub struct TW_STATUS {
    pub ConditionCode: u16,
    pub Reserved: u16,
}
const _: () = assert!(std::mem::size_of::<TW_STATUS>() == 4);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_EVENT {
    pub pEvent: usize,
    pub TWMessage: u16,
}
const _: () = assert!(std::mem::size_of::<TW_EVENT>() == 10);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_USERINTERFACE {
    pub ShowUI: u16,
    pub ModalUI: u16,
    pub hParent: usize,
}
const _: () = assert!(std::mem::size_of::<TW_USERINTERFACE>() == 12);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_CALLBACK {
    pub CallBackProc: usize,
    pub RefCon: u32,
    pub Message: i16,
}
const _: () = assert!(std::mem::size_of::<TW_CALLBACK>() == 14);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_CALLBACK2 {
    pub CallBackProc: usize,
    pub RefCon: usize,
    pub Message: i16,
}
const _: () = assert!(std::mem::size_of::<TW_CALLBACK2>() == 18);

#[repr(C, packed(2))]
#[derive(Clone, Copy)]
pub struct TW_ENTRYPOINT {
    pub Size: u32,
    pub DSM_Entry: usize,
    pub DSM_MemAllocate: usize,
    pub DSM_MemFree: usize,
    pub DSM_MemLock: usize,
    pub DSM_MemUnlock: usize,
}
const _: () = assert!(std::mem::size_of::<TW_ENTRYPOINT>() == 44);

// TWAIN 2.x memory allocator callbacks exposed via DAT_ENTRYPOINT / MSG_GET.
unsafe extern "win64" fn dsm_mem_allocate(size: u32) -> *mut c_void {
    GlobalAlloc(GMEM_MOVEABLE, size as usize)
}

unsafe extern "win64" fn dsm_mem_free(handle: *mut c_void) {
    let _ = GlobalFree(handle);
}

unsafe extern "win64" fn dsm_mem_lock(handle: *mut c_void) -> *mut c_void {
    GlobalLock(handle)
}

unsafe extern "win64" fn dsm_mem_unlock(handle: *mut c_void) {
    let _ = GlobalUnlock(handle);
}

fn entrypoints() -> TW_ENTRYPOINT {
    static EP: OnceLock<TW_ENTRYPOINT> = OnceLock::new();
    *EP.get_or_init(|| {
        let reg = |f: *const ()| {
            let p = f as usize;
            crate::register_native_va(p as u64, p);
            p
        };
        TW_ENTRYPOINT {
            Size: std::mem::size_of::<TW_ENTRYPOINT>() as u32,
            DSM_Entry: reg(DSM_Entry as *const ()),
            DSM_MemAllocate: reg(dsm_mem_allocate as *const ()),
            DSM_MemFree: reg(dsm_mem_free as *const ()),
            DSM_MemLock: reg(dsm_mem_lock as *const ()),
            DSM_MemUnlock: reg(dsm_mem_unlock as *const ()),
        }
    })
}

struct DiscoveredDevice {
    mod_path_w: Vec<u16>,
    identity: TW_IDENTITY,
}

struct ActiveSource {
    identity: TW_IDENTITY,
    hmod: usize,
    ds_entry: usize,
    pending_messages: VecDeque<u16>,
    ui_window: usize,
    event_window: usize,
    callback_proc: usize,
    callback_refcon: usize,
}

struct DsmState {
    initialized: bool,
    tw_cc: u16,
    next_source_id: u32,
    current_device: usize,
    parent_hwnd: usize,
    event_message: u32,
    detection_run: bool,
    processing_callback: bool,
    devices: Vec<DiscoveredDevice>,
    active_sources: Vec<ActiveSource>,
}

fn state() -> &'static Mutex<DsmState> {
    static STATE: OnceLock<Mutex<DsmState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DsmState {
            initialized: false,
            tw_cc: TWCC_SUCCESS,
            next_source_id: 1,
            current_device: 0,
            parent_hwnd: 0,
            event_message: 0,
            detection_run: false,
            processing_callback: false,
            devices: Vec::new(),
            active_sources: Vec::new(),
        })
    })
}

fn cstr_eq_34(a: &[u8; 34], b: &[u8; 34]) -> bool {
    let a_len = a.iter().position(|&c| c == 0).unwrap_or(34);
    let b_len = b.iter().position(|&c| c == 0).unwrap_or(34);
    a[..a_len] == b[..b_len]
}

fn collect_ds_files_recursive(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_ds_files_recursive(&p, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ds"))
        {
            out.push(p);
        }
    }
}

unsafe fn invoke_ds_entry(
    ds_entry: usize,
    origin: *mut TW_IDENTITY,
    dg: u32,
    dat: u16,
    msg: u16,
    data: *mut c_void,
) -> u16 {
    if ds_entry == 0 {
        return TWRC_FAILURE;
    }
    let ret = crate::call_guest8(
        ds_entry,
        origin as usize as u64,
        dg as u64,
        dat as u64,
        msg as u64,
        data as usize as u64,
        0,
        0,
        0,
    );
    (ret & 0xFFFF) as u16
}

unsafe fn autodetect_sources() {
    {
        let mut st = state().lock().unwrap();
        if st.detection_run {
            return;
        }
        st.detection_run = true;
    }

    // Resolve `C:\Windows\twain_64` via VFS and discover any installed guest `.ds` DLLs.
    let mut win_buf = [0u16; 260];
    let n = GetWindowsDirectoryW(win_buf.as_mut_ptr(), win_buf.len() as u32) as usize;
    let win_dir = if n > 0 && n < win_buf.len() {
        String::from_utf16_lossy(&win_buf[..n])
    } else {
        String::from("C:\\Windows")
    };
    let twain_win_dir = format!("{}\\twain_{}", win_dir.trim_end_matches('\\'), std::mem::size_of::<usize>() * 8);
    let Some(host_dir) = vfs::to_host(&twain_win_dir) else {
        return;
    };

    let mut ds_paths = Vec::new();
    if host_dir.is_dir() {
        collect_ds_files_recursive(&host_dir, &mut ds_paths);
    }

    for host_path in ds_paths {
        let Some(rel) = host_path.strip_prefix(&host_dir).ok() else {
            continue;
        };
        let win_full = format!(
            "{}\\{}",
            twain_win_dir,
            rel.to_string_lossy().replace('/', "\\")
        );
        let mut wide: Vec<u16> = win_full.encode_utf16().collect();
        wide.push(0);

        let hmod: HMODULE = LoadLibraryW(wide.as_ptr());
        if hmod.is_null() {
            continue;
        }
        let ds_entry = GetProcAddress(hmod, b"DS_Entry\0".as_ptr()) as usize;
        if ds_entry == 0 {
            FreeLibrary(hmod);
            continue;
        }

        let mut fake_origin: TW_IDENTITY = std::mem::zeroed();
        for _ in 0..32 {
            let mut src_id: TW_IDENTITY = std::mem::zeroed();
            let id_num = { state().lock().unwrap().next_source_id };
            src_id.Id = id_num;
            src_id.ProtocolMajor = TWON_PROTOCOLMAJOR;
            src_id.ProtocolMinor = TWON_PROTOCOLMINOR;
            let rc = invoke_ds_entry(
                ds_entry,
                &mut fake_origin,
                DG_CONTROL,
                DAT_IDENTITY,
                MSG_GET,
                (&mut src_id as *mut TW_IDENTITY).cast(),
            );
            if rc != TWRC_SUCCESS {
                break;
            }
            let mut st = state().lock().unwrap();
            let dup = st
                .devices
                .iter()
                .any(|d| cstr_eq_34(&d.identity.ProductName, &src_id.ProductName));
            if dup {
                break;
            }
            st.next_source_id = st.next_source_id.wrapping_add(1).max(1);
            st.devices.push(DiscoveredDevice {
                mod_path_w: wide.clone(),
                identity: src_id,
            });
        }
        FreeLibrary(hmod);
    }
}

unsafe fn handle_open_dsm(p_origin: *mut TW_IDENTITY, p_data: *mut c_void) -> u16 {
    let ev_msg = user_misc::RegisterWindowMessageA(b"WINE TWAIN_32 EVENT\0".as_ptr());
    let mut st = state().lock().unwrap();
    if !st.initialized {
        if !p_origin.is_null() {
            let mut orig = p_origin.read_unaligned();
            let groups = orig.SupportedGroups;
            if (groups & DF_APP2) != 0 {
                orig.SupportedGroups = groups | DF_DSM2;
                p_origin.write_unaligned(orig);
            }
        }
        // Per TWAIN DG_CONTROL/DAT_PARENT/MSG_OPENDSM, p_data is TW_MEMREF pointing to an HWND.
        st.parent_hwnd = if p_data.is_null() {
            0
        } else {
            (p_data as *const usize).read_unaligned()
        };
        st.event_message = ev_msg;
        st.current_device = 0;
        st.initialized = true;
        st.tw_cc = TWCC_SUCCESS;
        TWRC_SUCCESS
    } else {
        st.tw_cc = TWCC_SEQERROR;
        TWRC_FAILURE
    }
}

unsafe fn handle_close_dsm(p_origin: *mut TW_IDENTITY, _p_data: *mut c_void) -> u16 {
    let open_sources = {
        let mut st = state().lock().unwrap();
        if !st.initialized {
            st.tw_cc = TWCC_SEQERROR;
            return TWRC_FAILURE;
        }
        st.initialized = false;
        st.parent_hwnd = 0;
        st.tw_cc = TWCC_SUCCESS;
        std::mem::take(&mut st.active_sources)
    };
    // Close any lingering open data sources and release their loaded modules outside the mutex.
    for mut src in open_sources {
        let _ = invoke_ds_entry(
            src.ds_entry,
            p_origin,
            DG_CONTROL,
            DAT_IDENTITY,
            MSG_CLOSEDS,
            (&mut src.identity as *mut TW_IDENTITY).cast(),
        );
        if src.hmod != 0 {
            FreeLibrary(src.hmod as HMODULE);
        }
    }
    TWRC_SUCCESS
}

unsafe fn handle_get_status(p_data: *mut c_void) -> u16 {
    let mut st = state().lock().unwrap();
    if p_data.is_null() {
        st.tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    let status = TW_STATUS {
        ConditionCode: st.tw_cc,
        Reserved: 0,
    };
    (p_data as *mut TW_STATUS).write_unaligned(status);
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_get_entrypoint(p_data: *mut c_void) -> u16 {
    let mut st = state().lock().unwrap();
    if p_data.is_null() {
        st.tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    let ep_ptr = p_data as *mut TW_ENTRYPOINT;
    let in_size = ep_ptr.read_unaligned().Size;
    if (in_size as usize) < std::mem::size_of::<TW_ENTRYPOINT>() {
        st.tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    ep_ptr.write_unaligned(entrypoints());
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_identity_get_default(p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    autodetect_sources();
    let mut st = state().lock().unwrap();
    if st.devices.is_empty() {
        st.tw_cc = TWCC_NODS;
        return TWRC_FAILURE;
    }
    let id = st.devices[0].identity;
    (p_data as *mut TW_IDENTITY).write_unaligned(id);
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_identity_get_first(p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    autodetect_sources();
    let mut st = state().lock().unwrap();
    if st.devices.is_empty() {
        st.tw_cc = TWCC_NODS;
        return TWRC_FAILURE;
    }
    st.current_device = 0;
    let id = st.devices[0].identity;
    st.current_device = 1;
    (p_data as *mut TW_IDENTITY).write_unaligned(id);
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_identity_get_next(p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    let mut st = state().lock().unwrap();
    if st.devices.is_empty() || st.current_device >= st.devices.len() {
        st.tw_cc = TWCC_SUCCESS;
        return TWRC_ENDOFLIST;
    }
    let id = st.devices[st.current_device].identity;
    st.current_device += 1;
    (p_data as *mut TW_IDENTITY).write_unaligned(id);
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_open_ds(p_origin: *mut TW_IDENTITY, p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    {
        let mut st = state().lock().unwrap();
        if !st.initialized {
            st.tw_cc = TWCC_SEQERROR;
            return TWRC_FAILURE;
        }
    }
    autodetect_sources();

    let req = (p_data as *mut TW_IDENTITY).read_unaligned();
    let (mod_path_w, assigned_id) = {
        let mut st = state().lock().unwrap();
        if st.devices.is_empty() {
            st.tw_cc = TWCC_NODS;
            return TWRC_FAILURE;
        }
        let idx = if req.ProductName[0] != 0 {
            st.devices
                .iter()
                .position(|d| cstr_eq_34(&d.identity.ProductName, &req.ProductName))
                .unwrap_or(0)
        } else {
            0
        };
        let id = st.next_source_id;
        st.next_source_id = st.next_source_id.wrapping_add(1).max(1);
        (st.devices[idx].mod_path_w.clone(), id)
    };

    let hmod = LoadLibraryW(mod_path_w.as_ptr());
    if hmod.is_null() {
        state().lock().unwrap().tw_cc = TWCC_OPERATIONERROR;
        return TWRC_FAILURE;
    }
    let ds_entry = GetProcAddress(hmod, b"DS_Entry\0".as_ptr()) as usize;
    if ds_entry == 0 {
        FreeLibrary(hmod);
        state().lock().unwrap().tw_cc = TWCC_OPERATIONERROR;
        return TWRC_FAILURE;
    }

    let mut ident = req;
    ident.Id = assigned_id;
    (p_data as *mut TW_IDENTITY).write_unaligned(ident);

    if invoke_ds_entry(ds_entry, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_GET, p_data)
        != TWRC_SUCCESS
    {
        FreeLibrary(hmod);
        state().lock().unwrap().tw_cc = TWCC_OPERATIONERROR;
        return TWRC_FAILURE;
    }
    ident = (p_data as *mut TW_IDENTITY).read_unaligned();
    if (ident.SupportedGroups & DF_DS2) != 0 {
        let mut ep = entrypoints();
        let _ = invoke_ds_entry(
            ds_entry,
            p_origin,
            DG_CONTROL,
            DAT_ENTRYPOINT,
            MSG_SET,
            (&mut ep as *mut TW_ENTRYPOINT).cast(),
        );
    }
    if invoke_ds_entry(ds_entry, p_origin, DG_CONTROL, DAT_IDENTITY, MSG_OPENDS, p_data)
        != TWRC_SUCCESS
    {
        FreeLibrary(hmod);
        state().lock().unwrap().tw_cc = TWCC_OPERATIONERROR;
        return TWRC_FAILURE;
    }

    let final_ident = (p_data as *mut TW_IDENTITY).read_unaligned();
    let mut st = state().lock().unwrap();
    st.active_sources.push(ActiveSource {
        identity: final_ident,
        hmod: hmod as usize,
        ds_entry,
        pending_messages: VecDeque::new(),
        ui_window: 0,
        event_window: 0,
        callback_proc: 0,
        callback_refcon: 0,
    });
    st.tw_cc = TWCC_SUCCESS;
    TWRC_SUCCESS
}

unsafe fn handle_close_ds(p_origin: *mut TW_IDENTITY, p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADVALUE;
        return TWRC_FAILURE;
    }
    let req_id = (p_data as *const TW_IDENTITY).read_unaligned().Id;
    let removed = {
        let mut st = state().lock().unwrap();
        let Some(pos) = st
            .active_sources
            .iter()
            .position(|s| s.identity.Id == req_id)
        else {
            st.tw_cc = TWCC_NODS;
            return TWRC_FAILURE;
        };
        st.active_sources.remove(pos)
    };
    let rc = invoke_ds_entry(
        removed.ds_entry,
        p_origin,
        DG_CONTROL,
        DAT_IDENTITY,
        MSG_CLOSEDS,
        p_data,
    );
    if removed.hmod != 0 {
        FreeLibrary(removed.hmod as HMODULE);
    }
    state().lock().unwrap().tw_cc = if rc == TWRC_SUCCESS {
        TWCC_SUCCESS
    } else {
        TWCC_SEQERROR
    };
    rc
}

unsafe fn handle_user_select(_p_origin: *mut TW_IDENTITY, _p_data: *mut c_void) -> u16 {
    autodetect_sources();
    // Interactive source-picker dialog is unavailable in headless/native runtime; report cancel cleanly.
    state().lock().unwrap().tw_cc = TWCC_SUCCESS;
    TWRC_CANCEL
}

unsafe fn handle_control_null(
    p_origin: *mut TW_IDENTITY,
    p_dest: *mut TW_IDENTITY,
    msg: u16,
) -> u16 {
    if p_origin.is_null() {
        state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
        return TWRC_FAILURE;
    }
    if msg != MSG_CLOSEDSREQ && msg != MSG_DEVICEEVENT && msg != MSG_XFERREADY {
        state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
        return TWRC_FAILURE;
    }
    let origin_id = p_origin.read_unaligned().Id;

    let cb_info = {
        let mut st = state().lock().unwrap();
        let Some(idx) = st
            .active_sources
            .iter()
            .position(|s| s.identity.Id == origin_id)
        else {
            st.tw_cc = TWCC_BADPROTOCOL;
            return TWRC_FAILURE;
        };
        let cb = st.active_sources[idx].callback_proc;
        let refcon = st.active_sources[idx].callback_refcon;
        if cb != 0 {
            if st.processing_callback {
                st.tw_cc = TWCC_BADPROTOCOL;
                return TWRC_FAILURE;
            }
            st.processing_callback = true;
            Some((cb, refcon))
        } else {
            st.active_sources[idx].pending_messages.push_back(msg);
            None
        }
    };

    if let Some((cb, refcon)) = cb_info {
        let rc = (crate::call_guest8(
            cb,
            p_origin as usize as u64,
            p_dest as usize as u64,
            DG_CONTROL as u64,
            DAT_NULL as u64,
            msg as u64,
            refcon as u64,
            0,
            0,
        ) & 0xFFFF) as u16;
        let mut st = state().lock().unwrap();
        st.processing_callback = false;
        if rc != TWRC_SUCCESS {
            st.tw_cc = TWCC_BADPROTOCOL;
        }
        return rc;
    }

    let (ev_msg, parent, ui_w, ev_w) = {
        let st = state().lock().unwrap();
        let (ui_w, ev_w) = st
            .active_sources
            .iter()
            .find(|s| s.identity.Id == origin_id)
            .map(|s| (s.ui_window, s.event_window))
            .unwrap_or((0, 0));
        (st.event_message, st.parent_hwnd, ui_w, ev_w)
    };
    if ev_msg != 0 {
        if parent != 0 {
            message::PostMessageW(parent as HWND, ev_msg, 0 as WPARAM, 0 as LPARAM);
        }
        if ui_w != 0 && ui_w != parent {
            message::PostMessageW(ui_w as HWND, ev_msg, 0 as WPARAM, 0 as LPARAM);
        }
        if ev_w != 0 && ev_w != ui_w && ev_w != parent {
            message::PostMessageW(ev_w as HWND, ev_msg, 0 as WPARAM, 0 as LPARAM);
        }
        message::PostMessageW(std::ptr::null_mut(), ev_msg, 0 as WPARAM, 0 as LPARAM);
    }
    TWRC_SUCCESS
}

unsafe fn handle_process_event(dest_id: u32, p_data: *mut c_void) -> u16 {
    if p_data.is_null() {
        return TWRC_NOTDSEVENT;
    }
    let mut ev = (p_data as *mut TW_EVENT).read_unaligned();
    if ev.pEvent == 0 {
        return TWRC_NOTDSEVENT;
    }
    let win_msg = (ev.pEvent as *const MSG).read_unaligned();
    let (result, repost_hwnd, ev_msg) = {
        let mut st = state().lock().unwrap();
        let ev_msg = st.event_message;
        let Some(src) = st
            .active_sources
            .iter_mut()
            .find(|s| s.identity.Id == dest_id)
        else {
            return TWRC_NOTDSEVENT;
        };
        let mut res = TWRC_NOTDSEVENT;
        if win_msg.message == ev_msg && ev_msg != 0 {
            ev.TWMessage = src.pending_messages.pop_front().unwrap_or(MSG_NULL);
            (p_data as *mut TW_EVENT).write_unaligned(ev);
            res = TWRC_DSEVENT;
        }
        let mut repost = 0usize;
        if win_msg.hwnd != 0 {
            src.event_window = win_msg.hwnd;
            if !src.pending_messages.is_empty() {
                repost = win_msg.hwnd;
            }
        }
        (res, repost, ev_msg)
    };
    if repost_hwnd != 0 && ev_msg != 0 {
        let mut dummy: MSG = std::mem::zeroed();
        if message::PeekMessageW(&mut dummy, repost_hwnd as HWND, ev_msg, ev_msg, PM_NOREMOVE) == 0 {
            message::PostMessageW(repost_hwnd as HWND, ev_msg, 0, 0);
        }
    }
    result
}

unsafe fn source_manager_handler(
    p_origin: *mut TW_IDENTITY,
    dat: u16,
    msg: u16,
    p_data: *mut c_void,
) -> u16 {
    match dat {
        DAT_IDENTITY => match msg {
            MSG_CLOSEDS => handle_close_ds(p_origin, p_data),
            MSG_GETDEFAULT => handle_identity_get_default(p_data),
            MSG_GETFIRST => handle_identity_get_first(p_data),
            MSG_GETNEXT => handle_identity_get_next(p_data),
            MSG_OPENDS => handle_open_ds(p_origin, p_data),
            MSG_USERSELECT => handle_user_select(p_origin, p_data),
            _ => {
                state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
                TWRC_FAILURE
            }
        },
        DAT_PARENT => match msg {
            MSG_CLOSEDSM => handle_close_dsm(p_origin, p_data),
            MSG_OPENDSM => handle_open_dsm(p_origin, p_data),
            _ => {
                state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
                TWRC_FAILURE
            }
        },
        DAT_ENTRYPOINT => match msg {
            MSG_GET => handle_get_entrypoint(p_data),
            _ => {
                state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
                TWRC_FAILURE
            }
        },
        DAT_STATUS => match msg {
            MSG_GET => handle_get_status(p_data),
            _ => {
                state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
                TWRC_FAILURE
            }
        },
        _ => {
            state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
            TWRC_FAILURE
        }
    }
}

pub unsafe extern "win64" fn DSM_Entry(
    p_origin: *mut TW_IDENTITY,
    p_dest: *mut TW_IDENTITY,
    dg: DWORD,
    dat: u16,
    msg: u16,
    p_data: LPVOID,
) -> u16 {
    if dg == DG_CONTROL && dat == DAT_NULL {
        return handle_control_null(p_origin, p_dest, msg);
    }

    if !p_dest.is_null() {
        let dest_id = p_dest.read_unaligned().Id;
        let ds_entry = {
            let mut st = state().lock().unwrap();
            let Some(src) = st
                .active_sources
                .iter_mut()
                .find(|s| s.identity.Id == dest_id)
            else {
                st.tw_cc = TWCC_BADDEST;
                return TWRC_FAILURE;
            };
            if dg == DG_CONTROL
                && dat == DAT_USERINTERFACE
                && (msg == MSG_ENABLEDS || msg == MSG_ENABLEDSUIONLY)
                && !p_data.is_null()
            {
                let ui = (p_data as *const TW_USERINTERFACE).read_unaligned();
                src.ui_window = ui.hParent;
            }
            if dg == DG_CONTROL
                && msg == MSG_REGISTER_CALLBACK
                && (dat == DAT_CALLBACK || dat == DAT_CALLBACK2)
                && !p_data.is_null()
            {
                if dat == DAT_CALLBACK {
                    let cb = (p_data as *const TW_CALLBACK).read_unaligned();
                    src.callback_proc = cb.CallBackProc;
                    src.callback_refcon = cb.RefCon as usize;
                } else {
                    let cb = (p_data as *const TW_CALLBACK2).read_unaligned();
                    src.callback_proc = cb.CallBackProc;
                    src.callback_refcon = cb.RefCon;
                }
                st.tw_cc = TWCC_SUCCESS;
                return TWRC_SUCCESS;
            }
            src.ds_entry
        };

        if dg == DG_CONTROL && dat == DAT_EVENT && msg == MSG_PROCESSEVENT {
            let rc = handle_process_event(dest_id, p_data);
            if rc == TWRC_DSEVENT {
                return rc;
            }
        }

        state().lock().unwrap().tw_cc = TWCC_SUCCESS;
        return invoke_ds_entry(ds_entry, p_origin, dg, dat, msg, p_data);
    }

    match dg {
        DG_CONTROL => source_manager_handler(p_origin, dat, msg, p_data),
        _ => {
            state().lock().unwrap().tw_cc = TWCC_BADPROTOCOL;
            TWRC_FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_dsm_for_test() {
        let mut st = state().lock().unwrap();
        st.initialized = false;
        st.tw_cc = TWCC_SUCCESS;
        st.current_device = 0;
        st.parent_hwnd = 0;
        st.active_sources.clear();
        st.devices.clear();
        st.detection_run = true; // prevent host filesystem scan in unit tests
    }

    #[test]
    fn exports_and_ordinal_present_in_twaindsm_table() {
        assert!(crate::lookup("twaindsm.dll", "DSM_Entry").is_some());
        assert_eq!(ORDINALS, &[(1, "DSM_Entry")]);
    }

    #[test]
    fn dsm_open_close_status_enum_entrypoint_state_machine() {
        reset_dsm_for_test();
        unsafe {
            let mut app_id: TW_IDENTITY = std::mem::zeroed();
            app_id.ProtocolMajor = TWON_PROTOCOLMAJOR;
            app_id.ProtocolMinor = TWON_PROTOCOLMINOR;
            app_id.SupportedGroups = DG_CONTROL | DG_IMAGE | DF_APP2;

            let mut hwnd: usize = 0x1234;
            // Closing before open -> TWRC_FAILURE + TWCC_SEQERROR
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_CLOSEDSM, (&mut hwnd as *mut usize).cast()),
                TWRC_FAILURE
            );
            let mut status = TW_STATUS::default();
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_SUCCESS
            );
            let cc = { status.ConditionCode };
            assert_eq!(cc, TWCC_SEQERROR);
            // Status GET clears condition code to TWCC_SUCCESS
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_SUCCESS
            );
            let cc2 = { status.ConditionCode };
            assert_eq!(cc2, TWCC_SUCCESS);

            // Open DSM (sets DF_DSM2 on DF_APP2 origins and dereferences *(HWND*)p_data)
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_OPENDSM, (&mut hwnd as *mut usize).cast()),
                TWRC_SUCCESS
            );
            let sg = { app_id.SupportedGroups };
            assert_ne!(sg & DF_DSM2, 0);
            assert_eq!(state().lock().unwrap().parent_hwnd, 0x1234);

            // Double open -> TWCC_SEQERROR and MUST NOT overwrite stored parent_hwnd
            let mut other_hwnd: usize = 0x5678;
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_OPENDSM, (&mut other_hwnd as *mut usize).cast()),
                TWRC_FAILURE
            );
            assert_eq!(state().lock().unwrap().parent_hwnd, 0x1234);
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_SUCCESS
            );
            let cc3 = { status.ConditionCode };
            assert_eq!(cc3, TWCC_SEQERROR);

            // GETFIRST / GETNEXT / GETDEFAULT with no scanners installed
            let mut src: TW_IDENTITY = std::mem::zeroed();
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_GETFIRST, (&mut src as *mut TW_IDENTITY).cast()),
                TWRC_FAILURE
            );
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_SUCCESS
            );
            let cc4 = { status.ConditionCode };
            assert_eq!(cc4, TWCC_NODS);

            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_GETNEXT, (&mut src as *mut TW_IDENTITY).cast()),
                TWRC_ENDOFLIST
            );

            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_IDENTITY, MSG_USERSELECT, (&mut src as *mut TW_IDENTITY).cast()),
                TWRC_CANCEL
            );

            // DAT_ENTRYPOINT / MSG_GET
            let mut ep: TW_ENTRYPOINT = std::mem::zeroed();
            ep.Size = 4; // too small
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_ENTRYPOINT, MSG_GET, (&mut ep as *mut TW_ENTRYPOINT).cast()),
                TWRC_FAILURE
            );
            ep.Size = std::mem::size_of::<TW_ENTRYPOINT>() as u32;
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_ENTRYPOINT, MSG_GET, (&mut ep as *mut TW_ENTRYPOINT).cast()),
                TWRC_SUCCESS
            );
            let ep_entry = { ep.DSM_Entry };
            let ep_alloc = { ep.DSM_MemAllocate };
            assert_ne!(ep_entry, 0);
            assert_ne!(ep_alloc, 0);

            // Unknown destination -> TWCC_BADDEST
            let mut fake_dest: TW_IDENTITY = std::mem::zeroed();
            fake_dest.Id = 9999;
            assert_eq!(
                DSM_Entry(&mut app_id, &mut fake_dest, DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_FAILURE
            );
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_STATUS, MSG_GET, (&mut status as *mut TW_STATUS).cast()),
                TWRC_SUCCESS
            );
            let cc5 = { status.ConditionCode };
            assert_eq!(cc5, TWCC_BADDEST);

            // Close DSM cleanly
            assert_eq!(
                DSM_Entry(&mut app_id, std::ptr::null_mut(), DG_CONTROL, DAT_PARENT, MSG_CLOSEDSM, (&mut hwnd as *mut usize).cast()),
                TWRC_SUCCESS
            );
        }
    }
}
