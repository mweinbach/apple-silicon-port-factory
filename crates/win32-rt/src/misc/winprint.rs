//! winprint.dll: Windows standard print processor (`OpenPrintProcessor`,
//! `PrintDocumentOnPrintProcessor`, `EnumPrintProcessorDatatypesW`, etc.).
//!
//! Ported from Wine 11.23 dlls/winprint/ (LGPL-2.1-or-later).

use crate::misc::winspool_drv::{self, devmode::*, state::*};
use crate::strings::{read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTPROCESSOROPENDATA {
    pub pDevMode: *mut DEVMODEW,
    pub pDatatype: LPWSTR,
    pub pParameters: LPWSTR,
    pub pDocumentName: LPWSTR,
    pub JobId: u32,
    pub pOutputFile: LPWSTR,
    pub pPrinterName: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PRINTPROCESSOR_CAPS_1 {
    pub dwLevel: u32,
    pub dwNupOptions: u32,
    pub dwPageOrderFlags: u32,
    pub dwNumberOfCopies: u32,
}

const _: () = assert!(std::mem::size_of::<PRINTPROCESSOROPENDATA>() == 56);
const _: () = assert!(std::mem::size_of::<PRINTPROCESSOR_CAPS_1>() == 16);

struct PrintProcHandle {
    hport: HANDLE,
    doc_name: Option<String>,
    out_file: Option<String>,
    paused: bool,
    cancelled: bool,
}

unsafe impl Send for PrintProcHandle {}

struct WinprintState {
    next_id: usize,
    handles: HashMap<usize, PrintProcHandle>,
}

fn state() -> &'static Mutex<WinprintState> {
    static S: OnceLock<Mutex<WinprintState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(WinprintState { next_id: 0x5750_0001, handles: HashMap::new() }))
}

pub unsafe extern "win64" fn EnumPrintProcessorDatatypesW(
    _server: LPWSTR,
    _name: LPWSTR,
    level: u32,
    datatypes: *mut u8,
    size: u32,
    needed: *mut u32,
    returned: *mut u32,
) -> BOOL {
    if needed.is_null() || returned.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    const TYPES: &[&str] = &["RAW", "TEXT"];
    let mut packed = PackedBuf::new(
        TYPES.len() * std::mem::size_of::<DATATYPES_INFO_1W>(),
        datatypes as usize,
    );
    for (i, &t) in TYPES.iter().enumerate() {
        let info = DATATYPES_INFO_1W { pName: packed.push_wide(t) };
        packed.write_header_struct(i, &info);
    }
    let req = packed.total_len() as u32;
    std::ptr::write_unaligned(returned, 0);
    std::ptr::write_unaligned(needed, req);

    if level != 1 || (size > 0 && datatypes.is_null()) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    packed.commit(datatypes, size, needed, Some((returned, TYPES.len() as u32)))
}

pub unsafe extern "win64" fn OpenPrintProcessor(
    port: LPWSTR,
    open_data: *mut PRINTPROCESSOROPENDATA,
) -> HANDLE {
    if port.is_null() || open_data.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let od = std::ptr::read_unaligned(open_data);
    let Some(dt) = read_wide_z_opt(od.pDatatype, 256).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    if dt != "RAW" && dt != "TEXT" {
        set_last_error(ERROR_INVALID_DATATYPE);
        return std::ptr::null_mut();
    }
    let mut hport: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(port, &mut hport, std::ptr::null_mut()) == FALSE {
        return std::ptr::null_mut();
    }
    let doc_name = read_wide_z_opt(od.pDocumentName, 1024);
    let out_file = read_wide_z_opt(od.pOutputFile, 1024);

    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(0x5750_0001);
    st.handles.insert(
        id,
        PrintProcHandle { hport, doc_name, out_file, paused: false, cancelled: false },
    );
    id as HANDLE
}

pub unsafe extern "win64" fn PrintDocumentOnPrintProcessor(
    pp: HANDLE,
    doc_name: LPWSTR,
) -> BOOL {
    let (hport, title, out_file) = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.handles.get(&(pp as usize)) else {
            set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        if entry.cancelled {
            return TRUE;
        }
        (entry.hport, entry.doc_name.clone(), entry.out_file.clone())
    };

    let mut spool_data: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(doc_name, &mut spool_data, std::ptr::null_mut()) == FALSE {
        return FALSE;
    }

    let mut w_title = title.map(|s| to_wide_z(&s));
    let mut w_out = out_file.map(|s| to_wide_z(&s));
    let mut w_raw = to_wide_z("RAW");
    let mut di = DOC_INFO_1W {
        pDocName: w_title.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pOutputFile: w_out.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr()),
        pDatatype: w_raw.as_mut_ptr(),
    };

    if winspool_drv::StartDocPrinterW(hport, 1, &mut di as *mut DOC_INFO_1W as *mut u8) == 0 {
        winspool_drv::ClosePrinter(spool_data);
        return FALSE;
    }

    let mut buf = [0u8; 4096];
    let mut ok = TRUE;
    loop {
        let mut r = 0u32;
        if winspool_drv::ReadPrinter(spool_data, buf.as_mut_ptr() as LPVOID, buf.len() as u32, &mut r)
            == FALSE
            || r == 0
        {
            break;
        }
        let mut w = 0u32;
        if winspool_drv::WritePrinter(hport, buf.as_mut_ptr() as LPVOID, r, &mut w) == FALSE || w != r {
            ok = FALSE;
            break;
        }
    }

    winspool_drv::ClosePrinter(spool_data);
    let end_ok = winspool_drv::EndDocPrinter(hport);
    if ok == FALSE { FALSE } else { end_ok }
}

pub unsafe extern "win64" fn ControlPrintProcessor(pp: HANDLE, cmd: u32) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.handles.get_mut(&(pp as usize)) else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match cmd {
        JOB_CONTROL_PAUSE => {
            entry.paused = true;
            TRUE
        }
        JOB_CONTROL_RESUME => {
            entry.paused = false;
            TRUE
        }
        JOB_CONTROL_CANCEL => {
            entry.cancelled = true;
            TRUE
        }
        _ => {
            set_last_error(err::ERROR_CALL_NOT_IMPLEMENTED);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn ClosePrintProcessor(pp: HANDLE) -> BOOL {
    let entry = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handles
        .remove(&(pp as usize));
    let Some(entry) = entry else {
        set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    winspool_drv::ClosePrinter(entry.hport);
    TRUE
}

pub unsafe extern "win64" fn GetPrintProcessorCapabilities(
    datatype: LPWSTR,
    _flags: u32,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> u32 {
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    let Some(dt) = read_wide_z_opt(datatype, 256) else {
        return ERROR_INVALID_DATATYPE;
    };
    if dt != "RAW" && dt != "TEXT" {
        return ERROR_INVALID_DATATYPE;
    }
    let needed = std::mem::size_of::<PRINTPROCESSOR_CAPS_1>() as u32;
    if !pcb_needed.is_null() {
        std::ptr::write_unaligned(pcb_needed, needed);
    }
    if data.is_null() || cb_buf < needed {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    let caps = PRINTPROCESSOR_CAPS_1 {
        dwLevel: 1,
        dwNupOptions: 1,
        dwPageOrderFlags: 1, // NORMAL_PRINT
        dwNumberOfCopies: 1,
    };
    std::ptr::copy_nonoverlapping(
        (&caps as *const PRINTPROCESSOR_CAPS_1) as *const u8,
        data,
        needed as usize,
    );
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    let mut env4 = to_wide_z("Windows 4.0");
    let mut dll = to_wide_z("winprint.dll");
    let mut name = to_wide_z("winprint");
    winspool_drv::AddPrintProcessorW(
        std::ptr::null_mut(),
        env4.as_mut_ptr(),
        dll.as_mut_ptr(),
        name.as_mut_ptr(),
    );
    winspool_drv::AddPrintProcessorW(
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        dll.as_mut_ptr(),
        name.as_mut_ptr(),
    );
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn enum_datatypes_and_print_processor_roundtrip() {
        unsafe {
            let mut needed = 0u32;
            let mut count = 0u32;
            assert_eq!(
                EnumPrintProcessorDatatypesW(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    1,
                    std::ptr::null_mut(),
                    0,
                    &mut needed,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(needed > 0);

            let mut buf = vec![0u8; needed as usize + 1];
            let unaligned = buf.as_mut_ptr().add(1);
            assert_eq!(
                EnumPrintProcessorDatatypesW(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    1,
                    unaligned,
                    needed,
                    &mut needed,
                    &mut count,
                ),
                TRUE
            );
            assert_eq!(count, 2);
            let d0 = std::ptr::read_unaligned(unaligned as *const DATATYPES_INFO_1W);
            let d1 = std::ptr::read_unaligned(
                unaligned.add(std::mem::size_of::<DATATYPES_INFO_1W>()) as *const DATATYPES_INFO_1W,
            );
            assert_eq!(read_wide_z(d0.pName, 32), "RAW");
            assert_eq!(read_wide_z(d1.pName, 32), "TEXT");

            // Invalid datatype fails with ERROR_INVALID_DATATYPE
            let mut port = to_wide_z("FILE:");
            let mut bad_dt = to_wide_z("INVALID_DT");
            let mut od = PRINTPROCESSOROPENDATA {
                pDevMode: std::ptr::null_mut(),
                pDatatype: bad_dt.as_mut_ptr(),
                pParameters: std::ptr::null_mut(),
                pDocumentName: std::ptr::null_mut(),
                JobId: 0,
                pOutputFile: std::ptr::null_mut(),
                pPrinterName: std::ptr::null_mut(),
            };
            assert!(OpenPrintProcessor(port.as_mut_ptr(), &mut od).is_null());
            assert_eq!(get_last_error(), ERROR_INVALID_DATATYPE);

            // Open valid RAW print processor, test Control & Capabilities, then Close
            let mut raw_dt = to_wide_z("RAW");
            od.pDatatype = raw_dt.as_mut_ptr();
            let pp = OpenPrintProcessor(port.as_mut_ptr(), &mut od);
            assert!(!pp.is_null());
            assert_eq!(ControlPrintProcessor(pp, JOB_CONTROL_PAUSE), TRUE);
            assert_eq!(ControlPrintProcessor(pp, JOB_CONTROL_RESUME), TRUE);
            assert_eq!(ControlPrintProcessor(pp, 999), FALSE);
            assert_eq!(get_last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(ClosePrintProcessor(pp), TRUE);
            assert_eq!(ClosePrintProcessor(pp), FALSE);

            let mut caps = PRINTPROCESSOR_CAPS_1 {
                dwLevel: 0,
                dwNupOptions: 0,
                dwPageOrderFlags: 0,
                dwNumberOfCopies: 0,
            };
            let mut cneed = 0u32;
            assert_eq!(
                GetPrintProcessorCapabilities(
                    raw_dt.as_mut_ptr(),
                    0,
                    1,
                    &mut caps as *mut PRINTPROCESSOR_CAPS_1 as *mut u8,
                    std::mem::size_of::<PRINTPROCESSOR_CAPS_1>() as u32,
                    &mut cneed,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(caps.dwLevel, 1);
            assert_eq!(DllRegisterServer(), S_OK);
        }
    }
}
