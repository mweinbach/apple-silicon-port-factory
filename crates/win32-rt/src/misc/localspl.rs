//! localspl.dll: Local Print Provider and Local Port Monitor
//! (`InitializePrintMonitor`, `InitializePrintProvidor`, `Spl*`).
//!
//! Ported from Wine 11.23 dlls/localspl/ (LGPL-2.1-or-later).

use crate::misc::winprint;
use crate::misc::winspool_drv::{self, state::*};
use crate::strings::{read_wide_z, read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, Once, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const ROUTER_UNKNOWN: BOOL = 0;
pub const ROUTER_SUCCESS: BOOL = 1;

// ---------------------------------------------------------------------------
// MONITOR / MONITOREX / PRINTPROVIDOR ABI layouts (ddk/winsplp.h)
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct MONITOR {
    pub pfnEnumPorts: *const c_void,
    pub pfnOpenPort: *const c_void,
    pub pfnOpenPortEx: *const c_void,
    pub pfnStartDocPort: *const c_void,
    pub pfnWritePort: *const c_void,
    pub pfnReadPort: *const c_void,
    pub pfnEndDocPort: *const c_void,
    pub pfnClosePort: *const c_void,
    pub pfnAddPort: *const c_void,
    pub pfnAddPortEx: *const c_void,
    pub pfnConfigurePort: *const c_void,
    pub pfnDeletePort: *const c_void,
    pub pfnGetPrinterDataFromPort: *const c_void,
    pub pfnSetPortTimeOuts: *const c_void,
    pub pfnXcvOpenPort: *const c_void,
    pub pfnXcvDataPort: *const c_void,
    pub pfnXcvClosePort: *const c_void,
}

#[repr(C)]
pub struct MONITOREX {
    pub dwMonitorSize: u32,
    pub Monitor: MONITOR,
}

unsafe impl Sync for MONITOREX {}

const _: () = assert!(std::mem::size_of::<MONITOR>() == 17 * 8);
const _: () = assert!(std::mem::size_of::<MONITOREX>() == 144);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTPROVIDOR {
    pub fns: [*const c_void; 85],
}

unsafe impl Sync for PRINTPROVIDOR {}

const _: () = assert!(std::mem::size_of::<PRINTPROVIDOR>() == 85 * 8);

// ---------------------------------------------------------------------------
// Local Port Monitor callbacks
// ---------------------------------------------------------------------------

struct LocalMonPort {
    name: String,
    output_file: Option<String>,
    buf: Vec<u8>,
}

struct LocalMonXcv {
    name: String,
    granted_access: u32,
}

struct LocalMonState {
    next_id: usize,
    ports: HashMap<usize, LocalMonPort>,
    xcvs: HashMap<usize, LocalMonXcv>,
}

fn mon_state() -> &'static Mutex<LocalMonState> {
    static S: OnceLock<Mutex<LocalMonState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(LocalMonState {
            next_id: 0x4C4D_0001,
            ports: HashMap::new(),
            xcvs: HashMap::new(),
        })
    })
}

unsafe extern "win64" fn localmon_EnumPortsW(
    server: LPWSTR,
    level: u32,
    p_ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPortsW(server, level, p_ports, cb_buf, pcb_needed, pc_returned)
}

unsafe extern "win64" fn localmon_OpenPortW(name: LPWSTR, ph_port: *mut HANDLE) -> BOOL {
    if ph_port.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(port_name) = read_wide_z_opt(name, 1024).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let exists = {
        let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
        st.ports.iter().any(|p| p.name.eq_ignore_ascii_case(&port_name))
            || port_name.starts_with('/')
            || port_name.starts_with('|')
            || port_name.to_ascii_uppercase().starts_with("CUPS:")
            || port_name.to_ascii_uppercase().starts_with("LPR:")
    };
    if !exists {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    }
    let mut ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = ms.next_id;
    ms.next_id = ms.next_id.wrapping_add(1).max(0x4C4D_0001);
    ms.ports.insert(id, LocalMonPort { name: port_name, output_file: None, buf: Vec::new() });
    std::ptr::write_unaligned(ph_port, id as HANDLE);
    TRUE
}

unsafe extern "win64" fn localmon_StartDocPort(
    h_port: HANDLE,
    _printer_name: LPWSTR,
    _job_id: u32,
    _level: u32,
    p_doc_info: *mut u8,
) -> BOOL {
    let out_file = if p_doc_info.is_null() {
        None
    } else {
        let di = std::ptr::read_unaligned(p_doc_info as *const DOC_INFO_1W);
        read_wide_z_opt(di.pOutputFile, 1024).filter(|s| !s.is_empty())
    };
    let mut ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(port) = ms.ports.get_mut(&(h_port as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if port.name.eq_ignore_ascii_case("FILE:") && out_file.is_none() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    port.output_file = out_file;
    port.buf.clear();
    TRUE
}

unsafe extern "win64" fn localmon_WritePort(
    h_port: HANDLE,
    buf: *mut u8,
    cb_buf: u32,
    pcb_written: *mut u32,
) -> BOOL {
    if pcb_written.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pcb_written, 0);
    if cb_buf > 0 && buf.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let slice = if cb_buf == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(buf, cb_buf as usize)
    };
    let mut ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(port) = ms.ports.get_mut(&(h_port as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    port.buf.extend_from_slice(slice);
    std::ptr::write_unaligned(pcb_written, cb_buf);
    TRUE
}

unsafe extern "win64" fn localmon_EndDocPort(h_port: HANDLE) -> BOOL {
    let flush = {
        let mut ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(port) = ms.ports.get_mut(&(h_port as usize)) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let data = std::mem::take(&mut port.buf);
        port.output_file.take().map(|p| (p, data))
    };
    if let Some((path, data)) = flush {
        flush_job_to_output_file(&path, &data);
    }
    TRUE
}

unsafe extern "win64" fn localmon_ClosePort(h_port: HANDLE) -> BOOL {
    localmon_EndDocPort(h_port);
    let removed = mon_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ports
        .remove(&(h_port as usize))
        .is_some();
    if removed {
        TRUE
    } else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        FALSE
    }
}

unsafe extern "win64" fn localmon_AddPortExW(
    server: LPWSTR,
    level: u32,
    buffer: *mut u8,
    monitor_name: LPWSTR,
) -> BOOL {
    winspool_drv::AddPortExW(server, level, buffer, monitor_name)
}

unsafe extern "win64" fn localmon_XcvOpenPort(
    name: LPCWSTR,
    granted_access: u32,
    ph_xcv: *mut HANDLE,
) -> BOOL {
    if ph_xcv.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let target = read_wide_z_opt(name, 1024).unwrap_or_default();
    let mut ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
    let id = ms.next_id;
    ms.next_id = ms.next_id.wrapping_add(1).max(0x4C4D_0001);
    ms.xcvs.insert(id, LocalMonXcv { name: target, granted_access });
    std::ptr::write_unaligned(ph_xcv, id as HANDLE);
    TRUE
}

unsafe extern "win64" fn localmon_XcvDataPort(
    h_xcv: HANDLE,
    data_name: LPCWSTR,
    input_data: *mut u8,
    cb_input: u32,
    output_data: *mut u8,
    cb_output: u32,
    pcb_needed: *mut u32,
) -> u32 {
    if data_name.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let exists = {
        let ms = mon_state().lock().unwrap_or_else(|e| e.into_inner());
        ms.xcvs.get(&(h_xcv as usize)).map(|x| (x.name.len(), x.granted_access)).is_some()
    };
    if !exists {
        return err::ERROR_INVALID_HANDLE;
    }
    let cmd = read_wide_z(data_name, 1024);
    winspool_drv::xcv_data_impl(&cmd, input_data, cb_input, output_data, cb_output, pcb_needed)
}

unsafe extern "win64" fn localmon_XcvClosePort(h_xcv: HANDLE) -> BOOL {
    let removed = mon_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .xcvs
        .remove(&(h_xcv as usize))
        .is_some();
    if removed { TRUE } else { FALSE }
}

static MON_REG_ONCE: Once = Once::new();
static LOCAL_MONITOR_EX: MONITOREX = MONITOREX {
    dwMonitorSize: std::mem::size_of::<MONITOR>() as u32,
    Monitor: MONITOR {
        pfnEnumPorts: localmon_EnumPortsW as *const c_void,
        pfnOpenPort: localmon_OpenPortW as *const c_void,
        pfnOpenPortEx: std::ptr::null(),
        pfnStartDocPort: localmon_StartDocPort as *const c_void,
        pfnWritePort: localmon_WritePort as *const c_void,
        pfnReadPort: std::ptr::null(),
        pfnEndDocPort: localmon_EndDocPort as *const c_void,
        pfnClosePort: localmon_ClosePort as *const c_void,
        pfnAddPort: std::ptr::null(),
        pfnAddPortEx: localmon_AddPortExW as *const c_void,
        pfnConfigurePort: std::ptr::null(),
        pfnDeletePort: std::ptr::null(),
        pfnGetPrinterDataFromPort: std::ptr::null(),
        pfnSetPortTimeOuts: std::ptr::null(),
        pfnXcvOpenPort: localmon_XcvOpenPort as *const c_void,
        pfnXcvDataPort: localmon_XcvDataPort as *const c_void,
        pfnXcvClosePort: localmon_XcvClosePort as *const c_void,
    },
};

pub unsafe extern "win64" fn InitializePrintMonitor(regroot: LPWSTR) -> *const MONITOREX {
    let Some(root) = read_wide_z_opt(regroot, 1024).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null();
    };
    let _ = root;
    MON_REG_ONCE.call_once(|| {
        crate::com::register_vtable_ptrs(&[
            localmon_EnumPortsW as *const () as usize,
            localmon_OpenPortW as *const () as usize,
            localmon_StartDocPort as *const () as usize,
            localmon_WritePort as *const () as usize,
            localmon_EndDocPort as *const () as usize,
            localmon_ClosePort as *const () as usize,
            localmon_AddPortExW as *const () as usize,
            localmon_XcvOpenPort as *const () as usize,
            localmon_XcvDataPort as *const () as usize,
            localmon_XcvClosePort as *const () as usize,
        ]);
    });
    &LOCAL_MONITOR_EX
}

// ---------------------------------------------------------------------------
// PRINTPROVIDOR table & InitializePrintProvidor
// ---------------------------------------------------------------------------

unsafe extern "win64" fn prov_OpenPrinterEx(
    name: LPWSTR,
    ph_printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
    _client_info: *mut u8,
    _level: u32,
) -> BOOL {
    winspool_drv::OpenPrinterW(name, ph_printer, defaults)
}

unsafe extern "win64" fn prov_AddPrinterEx(
    name: LPWSTR,
    level: u32,
    p_printer: *mut u8,
    _client_info: *mut u8,
    _client_level: u32,
) -> HANDLE {
    winspool_drv::AddPrinterW(name, level, p_printer)
}

unsafe extern "win64" fn prov_GetPrinterDriverEx(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    _client_major: u32,
    _client_minor: u32,
    server_major: *mut u32,
    server_minor: *mut u32,
) -> BOOL {
    if !server_major.is_null() {
        std::ptr::write_unaligned(server_major, 3);
    }
    if !server_minor.is_null() {
        std::ptr::write_unaligned(server_minor, 0);
    }
    winspool_drv::GetPrinterDriverW(printer, env, level, info, cb_buf, pcb_needed)
}

unsafe extern "win64" fn prov_ShutDown(_reserved: LPVOID) -> BOOL {
    TRUE
}

unsafe extern "win64" fn prov_DeletePrinterData(printer: HANDLE, value_name: LPWSTR) -> u32 {
    let key = to_wide_z("PrinterDriverData");
    winspool_drv::DeletePrinterDataExW(printer, key.as_ptr(), value_name)
}

unsafe extern "win64" fn prov_DeletePrinterKey(printer: HANDLE, key_name: LPCWSTR) -> u32 {
    let Some(key) = read_wide_z_opt(key_name, 1024).filter(|s| !s.is_empty()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let mut st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    let Some(h) = st.handles.get(&(printer as usize)) else {
        return err::ERROR_INVALID_HANDLE;
    };
    let low = key.to_ascii_lowercase();
    let removed = match h.kind.clone() {
        OpenHandleKind::Server => st.server_data.remove(&low).is_some(),
        OpenHandleKind::Printer { printer_name, .. } => st
            .find_printer_mut(&printer_name)
            .and_then(|p| p.data_keys.remove(&low))
            .is_some(),
        _ => return err::ERROR_INVALID_HANDLE,
    };
    if removed { err::ERROR_SUCCESS } else { err::ERROR_FILE_NOT_FOUND }
}

unsafe extern "win64" fn prov_FlushPrinter(
    printer: HANDLE,
    p_buf: *mut u8,
    cb_buf: u32,
    pc_written: *mut u32,
    _sleep_ms: u32,
) -> BOOL {
    winspool_drv::WritePrinter(printer, p_buf as LPVOID, cb_buf, pc_written)
}

static PROV_REG_ONCE: Once = Once::new();
static LOCAL_PROVIDOR: PRINTPROVIDOR = PRINTPROVIDOR {
    fns: [
        winspool_drv::OpenPrinterW as *const c_void,                     // 0  fpOpenPrinter
        winspool_drv::SetJobW as *const c_void,                          // 1  fpSetJob
        winspool_drv::GetJobW as *const c_void,                          // 2  fpGetJob
        winspool_drv::EnumJobsW as *const c_void,                        // 3  fpEnumJobs
        winspool_drv::AddPrinterW as *const c_void,                      // 4  fpAddPrinter
        winspool_drv::DeletePrinter as *const c_void,                    // 5  fpDeletePrinter
        winspool_drv::SetPrinterW as *const c_void,                      // 6  fpSetPrinter
        winspool_drv::GetPrinterW as *const c_void,                      // 7  fpGetPrinter
        winspool_drv::EnumPrintersW as *const c_void,                    // 8  fpEnumPrinters
        winspool_drv::AddPrinterDriverW as *const c_void,                // 9  fpAddPrinterDriver
        winspool_drv::EnumPrinterDriversW as *const c_void,              // 10 fpEnumPrinterDrivers
        winspool_drv::GetPrinterDriverW as *const c_void,                // 11 fpGetPrinterDriver
        winspool_drv::GetPrinterDriverDirectoryW as *const c_void,       // 12 fpGetPrinterDriverDirectory
        winspool_drv::DeletePrinterDriverW as *const c_void,             // 13 fpDeletePrinterDriver
        winspool_drv::AddPrintProcessorW as *const c_void,               // 14 fpAddPrintProcessor
        winspool_drv::EnumPrintProcessorsW as *const c_void,             // 15 fpEnumPrintProcessors
        winspool_drv::GetPrintProcessorDirectoryW as *const c_void,      // 16 fpGetPrintProcessorDirectory
        winspool_drv::DeletePrintProcessorW as *const c_void,            // 17 fpDeletePrintProcessor
        winspool_drv::EnumPrintProcessorDatatypesW as *const c_void,     // 18 fpEnumPrintProcessorDatatypes
        winspool_drv::StartDocPrinterW as *const c_void,                 // 19 fpStartDocPrinter
        winspool_drv::StartPagePrinter as *const c_void,                 // 20 fpStartPagePrinter
        winspool_drv::WritePrinter as *const c_void,                     // 21 fpWritePrinter
        winspool_drv::EndPagePrinter as *const c_void,                   // 22 fpEndPagePrinter
        winspool_drv::AbortPrinter as *const c_void,                     // 23 fpAbortPrinter
        winspool_drv::ReadPrinter as *const c_void,                      // 24 fpReadPrinter
        winspool_drv::EndDocPrinter as *const c_void,                    // 25 fpEndDocPrinter
        winspool_drv::AddJobW as *const c_void,                          // 26 fpAddJob
        winspool_drv::ScheduleJob as *const c_void,                      // 27 fpScheduleJob
        winspool_drv::GetPrinterDataW as *const c_void,                  // 28 fpGetPrinterData
        winspool_drv::SetPrinterDataW as *const c_void,                  // 29 fpSetPrinterData
        winspool_drv::WaitForPrinterChange as *const c_void,             // 30 fpWaitForPrinterChange
        winspool_drv::ClosePrinter as *const c_void,                     // 31 fpClosePrinter
        winspool_drv::AddFormW as *const c_void,                         // 32 fpAddForm
        winspool_drv::DeleteFormW as *const c_void,                      // 33 fpDeleteForm
        winspool_drv::GetFormW as *const c_void,                         // 34 fpGetForm
        winspool_drv::SetFormW as *const c_void,                         // 35 fpSetForm
        winspool_drv::EnumFormsW as *const c_void,                       // 36 fpEnumForms
        winspool_drv::EnumMonitorsW as *const c_void,                    // 37 fpEnumMonitors
        winspool_drv::EnumPortsW as *const c_void,                       // 38 fpEnumPorts
        winspool_drv::AddPortW as *const c_void,                         // 39 fpAddPort
        winspool_drv::ConfigurePortW as *const c_void,                   // 40 fpConfigurePort
        winspool_drv::DeletePortW as *const c_void,                      // 41 fpDeletePort
        winspool_drv::CreatePrinterIC as *const c_void,                  // 42 fpCreatePrinterIC
        winspool_drv::PlayGdiScriptOnPrinterIC as *const c_void,         // 43 fpPlayGdiScriptOnPrinterIC
        winspool_drv::DeletePrinterIC as *const c_void,                  // 44 fpDeletePrinterIC
        winspool_drv::AddPrinterConnectionW as *const c_void,            // 45 fpAddPrinterConnection
        winspool_drv::DeletePrinterConnectionW as *const c_void,         // 46 fpDeletePrinterConnection
        winspool_drv::PrinterMessageBoxW as *const c_void,               // 47 fpPrinterMessageBox
        winspool_drv::AddMonitorW as *const c_void,                      // 48 fpAddMonitor
        winspool_drv::DeleteMonitorW as *const c_void,                   // 49 fpDeleteMonitor
        winspool_drv::ResetPrinterW as *const c_void,                    // 50 fpResetPrinter
        prov_GetPrinterDriverEx as *const c_void,                        // 51 fpGetPrinterDriverEx
        winspool_drv::FindFirstPrinterChangeNotification as *const c_void, // 52 fpFindFirstPrinterChangeNotification
        winspool_drv::FindClosePrinterChangeNotification as *const c_void, // 53 fpFindClosePrinterChangeNotification
        winspool_drv::AddPortExW as *const c_void,                       // 54 fpAddPortEx
        prov_ShutDown as *const c_void,                                  // 55 fpShutDown
        std::ptr::null(),                                                // 56 fpRefreshPrinterChangeNotification
        prov_OpenPrinterEx as *const c_void,                             // 57 fpOpenPrinterEx
        prov_AddPrinterEx as *const c_void,                              // 58 fpAddPrinterEx
        winspool_drv::SetPortW as *const c_void,                         // 59 fpSetPort
        winspool_drv::EnumPrinterDataW as *const c_void,                 // 60 fpEnumPrinterData
        prov_DeletePrinterData as *const c_void,                         // 61 fpDeletePrinterData
        winspool_drv::ClusterSplOpen as *const c_void,                   // 62 fpClusterSplOpen
        winspool_drv::ClusterSplClose as *const c_void,                  // 63 fpClusterSplClose
        winspool_drv::ClusterSplIsAlive as *const c_void,                // 64 fpClusterSplIsAlive
        winspool_drv::SetPrinterDataExW as *const c_void,                // 65 fpSetPrinterDataEx
        winspool_drv::GetPrinterDataExW as *const c_void,                // 66 fpGetPrinterDataEx
        winspool_drv::EnumPrinterDataExW as *const c_void,               // 67 fpEnumPrinterDataEx
        winspool_drv::EnumPrinterKeyW as *const c_void,                  // 68 fpEnumPrinterKey
        winspool_drv::DeletePrinterDataExW as *const c_void,             // 69 fpDeletePrinterDataEx
        prov_DeletePrinterKey as *const c_void,                          // 70 fpDeletePrinterKey
        winspool_drv::SeekPrinter as *const c_void,                      // 71 fpSeekPrinter
        winspool_drv::DeletePrinterDriverExW as *const c_void,           // 72 fpDeletePrinterDriverEx
        winspool_drv::AddPerMachineConnectionW as *const c_void,         // 73 fpAddPerMachineConnection
        winspool_drv::DeletePerMachineConnectionW as *const c_void,      // 74 fpDeletePerMachineConnection
        winspool_drv::EnumPerMachineConnectionsW as *const c_void,       // 75 fpEnumPerMachineConnections
        winspool_drv::XcvDataW as *const c_void,                         // 76 fpXcvData
        winspool_drv::AddPrinterDriverExW as *const c_void,              // 77 fpAddPrinterDriverEx
        winspool_drv::SplReadPrinter as *const c_void,                   // 78 fpSplReadPrinter
        winspool_drv::ForceUnloadDriver as *const c_void,                // 79 fpDriverUnloadComplete
        std::ptr::null(),                                                // 80 fpGetSpoolFileInfo
        std::ptr::null(),                                                // 81 fpCommitSpoolData
        std::ptr::null(),                                                // 82 fpCloseSpoolFileHandle
        prov_FlushPrinter as *const c_void,                              // 83 fpFlushPrinter
        winspool_drv::SendRecvBidiData as *const c_void,                 // 84 fpSendRecvBidiData
    ],
};

pub unsafe extern "win64" fn InitializePrintProvidor(
    providor: *mut PRINTPROVIDOR,
    cb_providor: u32,
    _reg_path: LPWSTR,
) -> BOOL {
    if providor.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    PROV_REG_ONCE.call_once(|| {
        for &p in &LOCAL_PROVIDOR.fns {
            let addr = p as usize;
            if addr != 0 {
                crate::register_native_va(addr as u64, addr);
            }
        }
    });
    let copy_len = (cb_providor as usize).min(std::mem::size_of::<PRINTPROVIDOR>());
    std::ptr::copy_nonoverlapping(
        (&LOCAL_PROVIDOR as *const PRINTPROVIDOR) as *const u8,
        providor as *mut u8,
        copy_len,
    );
    TRUE
}

// ---------------------------------------------------------------------------
// Print processor & Spl* exports from localspl.spec
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenPrintProcessor(
    port: LPWSTR,
    open_data: *mut winprint::PRINTPROCESSOROPENDATA,
) -> HANDLE {
    winprint::OpenPrintProcessor(port, open_data)
}

pub unsafe extern "win64" fn ClosePrintProcessor(pp: HANDLE) -> BOOL {
    winprint::ClosePrintProcessor(pp)
}

pub unsafe extern "win64" fn ControlPrintProcessor(pp: HANDLE, cmd: u32) -> BOOL {
    winprint::ControlPrintProcessor(pp, cmd)
}

pub unsafe extern "win64" fn EnumPrintProcessorDatatypesW(
    server: LPWSTR,
    name: LPWSTR,
    level: u32,
    datatypes: *mut u8,
    size: u32,
    needed: *mut u32,
    returned: *mut u32,
) -> BOOL {
    winprint::EnumPrintProcessorDatatypesW(server, name, level, datatypes, size, needed, returned)
}

pub unsafe extern "win64" fn GetPrintProcessorCapabilities(
    datatype: LPWSTR,
    flags: u32,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> u32 {
    winprint::GetPrintProcessorCapabilities(datatype, flags, level, data, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn PrintDocumentOnPrintProcessor(pp: HANDLE, doc_name: LPWSTR) -> BOOL {
    winprint::PrintDocumentOnPrintProcessor(pp, doc_name)
}

pub unsafe extern "win64" fn PrintProcLogEvent(_event: u32, _msg: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplCreateSpooler(
    _machine: LPWSTR,
    _level: u32,
    _init: LPVOID,
    _reserved: LPVOID,
) -> HANDLE {
    let mut h: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(std::ptr::null_mut(), &mut h, std::ptr::null_mut()) != FALSE {
        h
    } else {
        std::ptr::null_mut()
    }
}

pub unsafe extern "win64" fn SplCloseSpooler(h_spooler: HANDLE) -> BOOL {
    winspool_drv::ClosePrinter(h_spooler)
}

pub unsafe extern "win64" fn SplDeleteSpooler(h_spooler: HANDLE) -> BOOL {
    winspool_drv::ClosePrinter(h_spooler)
}

pub unsafe extern "win64" fn SplOpenPrinter(
    name: LPWSTR,
    ph_printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
    _client: *mut u8,
    _h_spooler: HANDLE,
    _level: u32,
) -> BOOL {
    winspool_drv::OpenPrinterW(name, ph_printer, defaults)
}

pub unsafe extern "win64" fn SplClosePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::ClosePrinter(printer)
}

pub unsafe extern "win64" fn SplResetPrinter(
    printer: HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
) -> BOOL {
    winspool_drv::ResetPrinterW(printer, defaults)
}

pub unsafe extern "win64" fn SplAddPrinter(
    name: LPWSTR,
    level: u32,
    p_printer: *mut u8,
    _h_spooler: HANDLE,
    _client: *mut u8,
    _client_level: u32,
) -> HANDLE {
    winspool_drv::AddPrinterW(name, level, p_printer)
}

pub unsafe extern "win64" fn SplDeletePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::DeletePrinter(printer)
}

pub unsafe extern "win64" fn SplGetPrinter(
    printer: HANDLE,
    level: u32,
    p_printer: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterW(printer, level, p_printer, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplSetPrinter(
    printer: HANDLE,
    level: u32,
    p_printer: *mut u8,
    command: u32,
) -> BOOL {
    winspool_drv::SetPrinterW(printer, level, p_printer, command)
}

pub unsafe extern "win64" fn SplEnumPrinters(
    flags: u32,
    name: LPWSTR,
    level: u32,
    p_printers: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::EnumPrintersW(flags, name, level, p_printers, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn SplAddForm(printer: HANDLE, level: u32, p_form: *mut u8) -> BOOL {
    winspool_drv::AddFormW(printer, level, p_form)
}

pub unsafe extern "win64" fn SplDeleteForm(printer: HANDLE, name: LPWSTR) -> BOOL {
    winspool_drv::DeleteFormW(printer, name)
}

pub unsafe extern "win64" fn SplGetForm(
    printer: HANDLE,
    name: LPWSTR,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetFormW(printer, name, level, p_form, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplSetForm(
    printer: HANDLE,
    name: LPWSTR,
    level: u32,
    p_form: *mut u8,
) -> BOOL {
    winspool_drv::SetFormW(printer, name, level, p_form)
}

pub unsafe extern "win64" fn SplEnumForms(
    printer: HANDLE,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumFormsW(printer, level, p_form, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn SplAddMonitor(
    name: LPWSTR,
    level: u32,
    p_monitors: *mut u8,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::AddMonitorW(name, level, p_monitors)
}

pub unsafe extern "win64" fn SplDeleteMonitor(
    name: LPWSTR,
    env: LPWSTR,
    monitor_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::DeleteMonitorW(name, env, monitor_name)
}

pub unsafe extern "win64" fn SplEnumMonitors(
    name: LPWSTR,
    level: u32,
    p_monitors: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::EnumMonitorsW(name, level, p_monitors, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn SplMonitorIsInstalled(monitor_name: LPCWSTR) -> BOOL {
    let Some(name) = read_wide_z_opt(monitor_name, 1024).filter(|s| !s.is_empty()) else {
        return FALSE;
    };
    let st = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if st.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn SplAddPort(
    name: LPWSTR,
    hwnd: HWND,
    monitor_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::AddPortW(name, hwnd, monitor_name)
}

pub unsafe extern "win64" fn SplAddPortEx(
    name: LPWSTR,
    level: u32,
    buffer: *mut u8,
    monitor_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::AddPortExW(name, level, buffer, monitor_name)
}

pub unsafe extern "win64" fn SplDeletePort(
    name: LPWSTR,
    hwnd: HWND,
    port_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::DeletePortW(name, hwnd, port_name)
}

pub unsafe extern "win64" fn SplEnumPorts(
    name: LPWSTR,
    level: u32,
    p_ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::EnumPortsW(name, level, p_ports, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn SplReenumeratePorts(_h_spooler: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplAddPrintProcessor(
    name: LPWSTR,
    env: LPWSTR,
    path_name: LPWSTR,
    proc_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::AddPrintProcessorW(name, env, path_name, proc_name)
}

pub unsafe extern "win64" fn SplDeletePrintProcessor(
    name: LPWSTR,
    env: LPWSTR,
    proc_name: LPWSTR,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::DeletePrintProcessorW(name, env, proc_name)
}

pub unsafe extern "win64" fn SplEnumPrintProcessors(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    p_info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::EnumPrintProcessorsW(name, env, level, p_info, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn SplEnumPrintProcessorDatatypes(
    name: LPWSTR,
    proc_name: LPWSTR,
    level: u32,
    p_datatypes: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::EnumPrintProcessorDatatypesW(
        name,
        proc_name,
        level,
        p_datatypes,
        cb_buf,
        pcb_needed,
        pc_returned,
    )
}

pub unsafe extern "win64" fn SplGetPrintProcessorDirectory(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::GetPrintProcessorDirectoryW(name, env, level, buf, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplAddPrinterDriverEx(
    name: LPWSTR,
    level: u32,
    info: *mut u8,
    flags: u32,
    _h_spooler: HANDLE,
    _use_scratch: BOOL,
) -> BOOL {
    winspool_drv::AddPrinterDriverExW(name, level, info, flags)
}

pub unsafe extern "win64" fn SplDeletePrinterDriverEx(
    name: LPWSTR,
    env: LPWSTR,
    driver_name: LPWSTR,
    delete_flag: u32,
    version_flag: u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::DeletePrinterDriverExW(name, env, driver_name, delete_flag, version_flag)
}

pub unsafe extern "win64" fn SplGetPrinterDriver(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterDriverW(printer, env, level, info, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplGetPrinterDriverEx(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    client_major: u32,
    client_minor: u32,
    server_major: *mut u32,
    server_minor: *mut u32,
) -> BOOL {
    prov_GetPrinterDriverEx(
        printer,
        env,
        level,
        info,
        cb_buf,
        pcb_needed,
        client_major,
        client_minor,
        server_major,
        server_minor,
    )
}

pub unsafe extern "win64" fn SplGetPrinterDriverDirectory(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    _h_spooler: HANDLE,
) -> BOOL {
    winspool_drv::GetPrinterDriverDirectoryW(name, env, level, buf, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplGetDriverDir(
    env: LPWSTR,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterDriverDirectoryW(std::ptr::null_mut(), env, 1, buf, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SplGetPrinterData(
    printer: HANDLE,
    value_name: LPWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    winspool_drv::GetPrinterDataW(printer, value_name, p_type, p_data, n_size, pcb_needed)
}

pub unsafe extern "win64" fn SplGetPrinterDataEx(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    winspool_drv::GetPrinterDataExW(printer, key_name, value_name, p_type, p_data, n_size, pcb_needed)
}

pub unsafe extern "win64" fn SplSetPrinterData(
    printer: HANDLE,
    value_name: LPWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    winspool_drv::SetPrinterDataW(printer, value_name, ty, p_data, cb_data)
}

pub unsafe extern "win64" fn SplSetPrinterDataEx(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    winspool_drv::SetPrinterDataExW(printer, key_name, value_name, ty, p_data, cb_data)
}

pub unsafe extern "win64" fn SplEnumPrinterDataEx(
    printer: HANDLE,
    key_name: LPCWSTR,
    p_enum: *mut u8,
    cb_enum: u32,
    pcb_enum: *mut u32,
    pn_enum: *mut u32,
) -> u32 {
    winspool_drv::EnumPrinterDataExW(printer, key_name, p_enum, cb_enum, pcb_enum, pn_enum)
}

pub unsafe extern "win64" fn SplEnumPrinterKey(
    printer: HANDLE,
    key_name: LPCWSTR,
    subkey: LPWSTR,
    cb_subkey: u32,
    pcb_subkey: *mut u32,
) -> u32 {
    winspool_drv::EnumPrinterKeyW(printer, key_name, subkey, cb_subkey, pcb_subkey)
}

pub unsafe extern "win64" fn SplDeletePrinterKey(printer: HANDLE, key_name: LPCWSTR) -> u32 {
    prov_DeletePrinterKey(printer, key_name)
}

pub unsafe extern "win64" fn SplXcvData(
    h_xcv: HANDLE,
    data_name: LPCWSTR,
    input_data: *mut u8,
    cb_input: u32,
    output_data: *mut u8,
    cb_output: u32,
    pcb_needed: *mut u32,
    pdw_status: *mut u32,
) -> BOOL {
    winspool_drv::XcvDataW(
        h_xcv,
        data_name,
        input_data,
        cb_input,
        output_data,
        cb_output,
        pcb_needed,
        pdw_status,
    )
}

pub unsafe extern "win64" fn SplBroadcastChange(_h_spooler: HANDLE, _msg: u32, _wparam: usize, _lparam: isize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplConfigChange(_h_spooler: HANDLE, _flags: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplCopyFileEvent(_printer: HANDLE, _key: LPCWSTR, _event: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplCopyNumberOfFiles(_src: LPCWSTR, _dst: LPCWSTR, _files: LPCWSTR, _flags: u32) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SplDriverEvent(_name: LPCWSTR, _event: i32, _lparam: isize) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplGetPrinterExtra(_printer: HANDLE, pp_extra: *mut LPVOID) -> BOOL {
    if !pp_extra.is_null() {
        std::ptr::write_unaligned(pp_extra, std::ptr::null_mut());
    }
    TRUE
}

pub unsafe extern "win64" fn SplGetPrinterExtraEx(
    _printer: HANDLE,
    pp_extra: *mut LPVOID,
) -> BOOL {
    if !pp_extra.is_null() {
        std::ptr::write_unaligned(pp_extra, std::ptr::null_mut());
    }
    TRUE
}

pub unsafe extern "win64" fn SplSetPrinterExtra(_printer: HANDLE, _extra: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplSetPrinterExtraEx(_printer: HANDLE, _extra: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplLoadLibraryTheCopyFileModule(_dll: LPCWSTR) -> HMODULE {
    set_last_error(err::ERROR_MOD_NOT_FOUND);
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn initialize_print_monitor_and_xcv_roundtrip() {
        unsafe {
            assert!(InitializePrintMonitor(std::ptr::null_mut()).is_null());
            assert_eq!(get_last_error(), err::ERROR_INVALID_PARAMETER);

            let mut reg = to_wide_z(r"System\CurrentControlSet\Control\Print\Monitors\Local Port");
            let mon = InitializePrintMonitor(reg.as_mut_ptr());
            assert!(!mon.is_null());
            assert_eq!((*mon).dwMonitorSize as usize, std::mem::size_of::<MONITOR>());
            assert!(!(*mon).Monitor.pfnEnumPorts.is_null());
            assert!(!(*mon).Monitor.pfnXcvOpenPort.is_null());
            assert!(!(*mon).Monitor.pfnXcvDataPort.is_null());

            // Test Xcv Open/Data/Close
            let target = to_wide_z("Local Port");
            let mut hxcv: HANDLE = std::ptr::null_mut();
            assert_eq!(localmon_XcvOpenPort(target.as_ptr(), 1, &mut hxcv), TRUE);
            assert!(!hxcv.is_null());

            let cmd = to_wide_z("GetTransmissionRetryTimeout");
            let mut timeout = 0u32;
            let mut needed = 0u32;
            assert_eq!(
                localmon_XcvDataPort(
                    hxcv,
                    cmd.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut timeout as *mut u32 as *mut u8,
                    4,
                    &mut needed,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(timeout, 45);
            assert_eq!(localmon_XcvClosePort(hxcv), TRUE);
        }
    }

    #[test]
    fn initialize_print_providor_and_spl_queries() {
        unsafe {
            let mut prov = PRINTPROVIDOR { fns: [std::ptr::null(); 85] };
            assert_eq!(
                InitializePrintProvidor(
                    &mut prov,
                    std::mem::size_of::<PRINTPROVIDOR>() as u32,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            assert!(!prov.fns[0].is_null()); // fpOpenPrinter
            assert!(!prov.fns[8].is_null()); // fpEnumPrinters
            assert!(!prov.fns[76].is_null()); // fpXcvData

            let mon_name = to_wide_z("Local Port");
            assert_eq!(SplMonitorIsInstalled(mon_name.as_ptr()), TRUE);
            let bad_mon = to_wide_z("NoSuchMonitor_XYZ");
            assert_eq!(SplMonitorIsInstalled(bad_mon.as_ptr()), FALSE);

            let mut dir_buf = [0u16; 260];
            let mut needed = 0u32;
            assert_eq!(
                SplGetDriverDir(
                    std::ptr::null_mut(),
                    dir_buf.as_mut_ptr() as *mut u8,
                    (dir_buf.len() * 2) as u32,
                    &mut needed,
                ),
                TRUE
            );
            let dir_s = read_wide_z(dir_buf.as_ptr(), dir_buf.len());
            assert!(dir_s.contains(r"\spool\DRIVERS\x64"));
        }
    }
}
